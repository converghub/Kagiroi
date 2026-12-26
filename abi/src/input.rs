// DisplayOS input routing ABI (v1): shared ring for key/pointer events.

pub const INPUT_RING_MAGIC: u32 = 0x4950_4E54; // 'INPT'
pub const INPUT_RING_VER_V1: u16 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InputRingHdr {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub capacity: u32, // number of InputEventV1 slots
    pub prod: u32,
    pub cons: u32,
}

pub const INPUT_KIND_KEY: u16 = 1;
pub const INPUT_KIND_POINTER: u16 = 2;

pub const INPUT_KEY_FLAG_CHAR: u16 = 1 << 0;
pub const INPUT_KEY_FLAG_PRESSED: u16 = 1 << 1;

pub const INPUT_POINTER_FLAG_MOVED: u16 = 1 << 0;

// Key codes for non-char events.
pub const INPUT_KEY_UNKNOWN: u16 = 0;
pub const INPUT_KEY_TAB: u16 = 1;
pub const INPUT_KEY_ALT_TAB: u16 = 2;
pub const INPUT_KEY_ENTER: u16 = 3;
pub const INPUT_KEY_ESC: u16 = 4;
pub const INPUT_KEY_BACKSPACE: u16 = 5;
pub const INPUT_KEY_LEFT: u16 = 6;
pub const INPUT_KEY_RIGHT: u16 = 7;
pub const INPUT_KEY_UP: u16 = 8;
pub const INPUT_KEY_DOWN: u16 = 9;
pub const INPUT_KEY_CTRL_U: u16 = 10;
pub const INPUT_KEY_CTRL_A: u16 = 11;
pub const INPUT_KEY_CTRL_E: u16 = 12;
pub const INPUT_KEY_CTRL_K: u16 = 13;
pub const INPUT_KEY_CTRL_W: u16 = 14;
pub const INPUT_KEY_CTRL_Z: u16 = 15;
pub const INPUT_KEY_CTRL_R: u16 = 16;
pub const INPUT_KEY_CTRL_C: u16 = 17;
pub const INPUT_KEY_CTRL_V: u16 = 18;
pub const INPUT_KEY_WORD_LEFT: u16 = 19;
pub const INPUT_KEY_WORD_RIGHT: u16 = 20;
pub const INPUT_KEY_F1: u16 = 21;
pub const INPUT_KEY_F2: u16 = 22;
pub const INPUT_KEY_F3: u16 = 23;
pub const INPUT_KEY_F4: u16 = 24;
pub const INPUT_KEY_F5: u16 = 25;
pub const INPUT_KEY_F6: u16 = 26;
pub const INPUT_KEY_F7: u16 = 27;
pub const INPUT_KEY_F8: u16 = 28;
pub const INPUT_KEY_F9: u16 = 29;
pub const INPUT_KEY_ALT_DIGIT: u16 = 30; // use `b` for digit

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct InputEventV1 {
    pub kind: u16,
    pub flags: u16,
    pub a: i32,
    pub b: i32,
    pub c: i32,
    pub d: i32,
}
