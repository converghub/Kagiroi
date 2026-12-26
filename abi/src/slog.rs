// 4-byte magic 'SLOG'
pub const MAGIC: u32 = 0x534C_4F47;
pub const VERSION_1: u16 = 1;
pub const VERSION_2: u16 = 2;

// Facilities (extensible)
pub mod facility {
    pub const KERNEL: u16 = 1;
    pub const SCHED: u16 = 2;
    pub const IRQ: u16 = 3;
    pub const GUI: u16 = 10;
    pub const HUD: u16 = 11;
    pub const LOGTEXT: u16 = 20;
    pub const STORAGE: u16 = 21;
    pub const NETWORK: u16 = 22;
    pub const DIAG: u16 = 23;
    pub const ORCH: u16 = 24;
    pub const SHELL: u16 = 25;
}

// Levels (align roughly with kernel LogLevel)
pub mod level {
    pub const DEBUG: u8 = 1;
    pub const INFO: u8 = 2;
    pub const WARN: u8 = 3;
    pub const ERROR: u8 = 4;
    pub const FATAL: u8 = 5;
}

// Header flags (version 2+)
pub mod flags {
    pub const TRUNCATED: u8 = 1 << 0;
}

// Binary header placed at the beginning of a ring record payload
// Little-endian fields; payload follows immediately with `payload_len` bytes.
#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct HeaderV1 {
    pub magic: u32,    // 'SLOG'
    pub version: u16,  // 1
    pub facility: u16, // facility::*
    pub level: u8,     // level::*
    pub reserved: u8,  // align
    pub ts_tsc: u64,   // rdtsc if available
    pub payload_len: u16,
}

// Header v2 adds seq + flags for drop/truncation detection.
// Little-endian fields; payload follows immediately with `payload_len` bytes.
#[repr(C, packed)]
#[derive(Copy, Clone)]
pub struct HeaderV2 {
    pub magic: u32,    // 'SLOG'
    pub version: u16,  // 2
    pub facility: u16, // facility::*
    pub level: u8,     // level::*
    pub flags: u8,     // flags::*
    pub reserved: u16, // align / future use
    pub ts_tsc: u64,   // rdtsc if available
    pub seq: u64,      // monotonic sequence number
    pub payload_len: u16,
}
