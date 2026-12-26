use crate::drivers::framebuffer;

#[inline]
pub fn write_dec_u32(mut v: u32) {
    let mut tmp: [u8; 12] = [0; 12];
    let mut n = 0;
    if v == 0 {
        framebuffer::write_char('0');
        return;
    }
    while v > 0 {
        let d = (v % 10) as u8;
        tmp[n] = b'0' + d;
        n += 1;
        v /= 10;
    }
    while n > 0 {
        n -= 1;
        framebuffer::write_char(tmp[n] as char);
    }
}

#[inline]
pub fn hex_digit(d: u8) -> char {
    match d {
        0..=9 => (b'0' + d) as char,
        10..=15 => (b'a' + (d - 10)) as char,
        _ => '?',
    }
}

#[inline]
pub fn write_hex_u32(v: u32) {
    let mut shift: i32 = 28;
    let mut started = false;
    while shift >= 0 {
        let nib = ((v >> shift) & 0xF) as u8;
        if nib != 0 || started {
            framebuffer::write_char(hex_digit(nib));
            started = true;
        }
        shift -= 4;
    }
    if !started {
        framebuffer::write_char('0');
    }
}

#[inline]
pub fn write_hex_u64(v: u64) {
    let mut shift: i32 = 60;
    let mut started = false;
    while shift >= 0 {
        let nib = ((v >> shift) & 0xF) as u8;
        if nib != 0 || started {
            framebuffer::write_char(hex_digit(nib));
            started = true;
        }
        shift -= 4;
    }
    if !started {
        framebuffer::write_char('0');
    }
}
