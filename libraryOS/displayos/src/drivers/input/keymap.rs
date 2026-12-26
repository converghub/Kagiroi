const KEY_ZENKAKUHANKAKU: u16 = 85;
const KEY_RO: u16 = 89;
const KEY_KATAKANA: u16 = 90;
const KEY_HIRAGANA: u16 = 91;
const KEY_HENKAN: u16 = 92;
const KEY_KATAKANAHIRAGANA: u16 = 93;
const KEY_MUHENKAN: u16 = 94;
const KEY_HANGEUL: u16 = 122;
const KEY_HANJA: u16 = 123;
const KEY_YEN: u16 = 124;
const KEY_KPENTER: u16 = 96;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_KPSLASH: u16 = 98;
const KEY_SYSRQ: u16 = 99;
const KEY_RIGHTALT: u16 = 100;
const KEY_HOME: u16 = 102;
const KEY_UP: u16 = 103;
const KEY_PAGEUP: u16 = 104;
const KEY_LEFT: u16 = 105;
const KEY_RIGHT: u16 = 106;
const KEY_END: u16 = 107;
const KEY_DOWN: u16 = 108;
const KEY_PAGEDOWN: u16 = 109;
const KEY_INSERT: u16 = 110;
const KEY_DELETE: u16 = 111;
const KEY_MUTE: u16 = 113;
const KEY_VOLUMEDOWN: u16 = 114;
const KEY_VOLUMEUP: u16 = 115;
const KEY_PAUSE: u16 = 119;
const KEY_LEFTMETA: u16 = 125;
const KEY_RIGHTMETA: u16 = 126;
const KEY_MENU: u16 = 139;
const KEY_CALC: u16 = 140;
const KEY_WWW: u16 = 150;
const KEY_NEXTSONG: u16 = 163;
const KEY_PLAYPAUSE: u16 = 164;
const KEY_PREVIOUSSONG: u16 = 165;
const KEY_STOPCD: u16 = 166;
const KEY_PRINT: u16 = 210;

#[derive(Clone, Copy)]
pub(crate) enum ScancodeSeq {
    Single(u8),
    E0(u8),
}

pub(crate) fn keycode_to_scancode_seq(code: u16) -> Option<ScancodeSeq> {
    // Below 0x58 a key code is its scancode, but for this one: scancode 0x55
    // means nothing, and the key is named like its Japanese neighbors below.
    if (1..=0x58).contains(&code) && code != KEY_ZENKAKUHANKAKU {
        return Some(ScancodeSeq::Single(code as u8));
    }
    match code {
        // The keys of a Japanese keyboard, as its set 1 codes behind E0. A
        // Mac's Kana and Eisu keys arrive as the first pair of Korean ones.
        KEY_HANGEUL => Some(ScancodeSeq::E0(0x72)),
        KEY_HANJA => Some(ScancodeSeq::E0(0x71)),
        KEY_ZENKAKUHANKAKU => Some(ScancodeSeq::E0(0x76)),
        KEY_HIRAGANA => Some(ScancodeSeq::E0(0x77)),
        KEY_KATAKANA => Some(ScancodeSeq::E0(0x78)),
        KEY_KATAKANAHIRAGANA => Some(ScancodeSeq::E0(0x70)),
        KEY_HENKAN => Some(ScancodeSeq::E0(0x79)),
        KEY_MUHENKAN => Some(ScancodeSeq::E0(0x7B)),
        KEY_RO => Some(ScancodeSeq::E0(0x73)),
        KEY_YEN => Some(ScancodeSeq::E0(0x7D)),
        KEY_KPENTER => Some(ScancodeSeq::E0(0x1C)),
        KEY_RIGHTCTRL => Some(ScancodeSeq::E0(0x1D)),
        KEY_KPSLASH => Some(ScancodeSeq::E0(0x35)),
        KEY_SYSRQ | KEY_PRINT => Some(ScancodeSeq::E0(0x37)),
        KEY_RIGHTALT => Some(ScancodeSeq::E0(0x38)),
        KEY_HOME => Some(ScancodeSeq::E0(0x47)),
        KEY_UP => Some(ScancodeSeq::E0(0x48)),
        KEY_PAGEUP => Some(ScancodeSeq::E0(0x49)),
        KEY_LEFT => Some(ScancodeSeq::E0(0x4B)),
        KEY_RIGHT => Some(ScancodeSeq::E0(0x4D)),
        KEY_END => Some(ScancodeSeq::E0(0x4F)),
        KEY_DOWN => Some(ScancodeSeq::E0(0x50)),
        KEY_PAGEDOWN => Some(ScancodeSeq::E0(0x51)),
        KEY_INSERT => Some(ScancodeSeq::E0(0x52)),
        KEY_DELETE => Some(ScancodeSeq::E0(0x53)),
        KEY_LEFTMETA => Some(ScancodeSeq::E0(0x5B)),
        KEY_RIGHTMETA => Some(ScancodeSeq::E0(0x5C)),
        KEY_MENU => Some(ScancodeSeq::E0(0x5D)),
        KEY_MUTE => Some(ScancodeSeq::E0(0x20)),
        KEY_CALC => Some(ScancodeSeq::E0(0x21)),
        KEY_PLAYPAUSE => Some(ScancodeSeq::E0(0x22)),
        KEY_STOPCD => Some(ScancodeSeq::E0(0x24)),
        KEY_PREVIOUSSONG => Some(ScancodeSeq::E0(0x10)),
        KEY_NEXTSONG => Some(ScancodeSeq::E0(0x19)),
        KEY_VOLUMEDOWN => Some(ScancodeSeq::E0(0x2E)),
        KEY_VOLUMEUP => Some(ScancodeSeq::E0(0x30)),
        KEY_WWW => Some(ScancodeSeq::E0(0x32)),
        KEY_PAUSE => None,
        _ => None,
    }
}

/// The scancode bytes of a key that goes down or up.
pub(crate) fn keycode_bytes(code: u16, down: bool) -> [Option<u8>; 2] {
    let edge = |byte: u8| Some(if down { byte } else { byte | 0x80 });
    match keycode_to_scancode_seq(code) {
        Some(ScancodeSeq::Single(byte)) => [None, edge(byte)],
        Some(ScancodeSeq::E0(byte)) => [Some(0xE0), edge(byte)],
        None => [None, None],
    }
}

pub(crate) fn msc_scan_to_scancode_seq(scan: u32) -> Option<ScancodeSeq> {
    if scan == 0 {
        return None;
    }
    if scan <= 0xFF {
        let mut code = scan as u8;
        if (code & 0x80) != 0 {
            code &= 0x7F;
        }
        return Some(ScancodeSeq::Single(code));
    }
    if scan <= 0xFFFF {
        let hi = (scan >> 8) as u8;
        let mut lo = scan as u8;
        if (lo & 0x80) != 0 {
            lo &= 0x7F;
        }
        if hi == 0xE0 {
            return Some(ScancodeSeq::E0(lo));
        }
    }
    None
}
