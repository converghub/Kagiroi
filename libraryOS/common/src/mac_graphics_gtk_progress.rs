//! A single read of existing Wayland state, never surface or CPU proof.
pub const BYTES: usize = 128;
pub const OBSERVED: u32 = 1;
pub const BUSY: u32 = 2;
pub const NO_CONFIGURE_KEY: u32 = 3;
pub const NO_RUNTIME: u32 = 4;
pub const NO_CLIENT: u32 = 5;
pub const NO_SURFACE: u32 = 6;
pub const FOREIGN_OR_STALE: u32 = 7;
pub const CONFIGURED: u32 = 1;
pub const MAPPED_READY: u32 = 2;
pub const COMMIT_AFTER_ACK: u32 = 4;
pub const PENDING_ATTACH: u32 = 8;
pub const HAS_CURRENT_BUFFER: u32 = 16;
pub const MAPPED: u32 = 32;
pub const APP_ID_MATCH: u32 = 64;
pub const INITIAL_CONFIGURE_SENT: u32 = 128;
pub const BUFFER_EXISTS: u32 = 256;
pub const BUFFER_GEOMETRY_VALID: u32 = 512;
pub const POOL_EXISTS: u32 = 1024;
pub const POOL_MAPPED: u32 = 2048;
pub const BUFFER_SPAN_VALID: u32 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressV1 {
    pub status: u32,
    pub flags: u32,
    pub pid: u32,
    pub client: u32,
    pub xdg_surface: u32,
    pub key_serial: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    pub peer_pid: u32,
    pub wl_surface: u32,
    pub toplevel: u32,
    pub window: u32,
    pub configured_serial: u32,
    pub acked_serial: u32,
    pub commit_count: u32,
    pub client_buffer_count: u32,
    pub client_pool_count: u32,
    pub pending_buffer: u32,
    pub current_buffer: u32,
    pub client_first_attach_ms: u64,
    pub client_first_ack_ms: u64,
    pub client_first_commit_ms: u64,
    pub snapshot_controller_ms: u64,
}
impl ProgressV1 {
    pub const fn unavailable(pid: u32, request_seq: u64, request_trace: u64, status: u32) -> Self {
        Self {
            status,
            flags: 0,
            pid,
            client: 0,
            xdg_surface: 0,
            key_serial: 0,
            request_seq,
            request_trace,
            peer_pid: 0,
            wl_surface: 0,
            toplevel: 0,
            window: 0,
            configured_serial: 0,
            acked_serial: 0,
            commit_count: 0,
            client_buffer_count: 0,
            client_pool_count: 0,
            pending_buffer: 0,
            current_buffer: 0,
            client_first_attach_ms: 0,
            client_first_ack_ms: 0,
            client_first_commit_ms: 0,
            snapshot_controller_ms: 0,
        }
    }
    pub fn valid(&self) -> bool {
        if !abi::proc::is_dynamic_pid_v1(self.pid)
            || self.request_seq == 0
            || self.request_trace == 0
            || !(OBSERVED..=FOREIGN_OR_STALE).contains(&self.status)
            || self.flags & !8191 != 0
        {
            return false;
        }
        let key = [self.client, self.xdg_surface, self.key_serial];
        if !(key.iter().all(|v| *v == 0) || key.iter().all(|v| *v != 0)) {
            return false;
        }
        if self.status != OBSERVED {
            let empty =
                Self::unavailable(self.pid, self.request_seq, self.request_trace, self.status);
            let mut compare = *self;
            compare.client = 0;
            compare.xdg_surface = 0;
            compare.key_serial = 0;
            return compare == empty && (self.status != NO_CONFIGURE_KEY || self.client == 0);
        }
        key.iter().all(|v| *v != 0)
            && self.peer_pid == self.pid
            && self.wl_surface != 0
            && self.toplevel != 0
            && (self.configured_serial == self.key_serial || self.acked_serial == self.key_serial)
            && (self.flags & HAS_CURRENT_BUFFER != 0) == (self.current_buffer != 0)
            && (self.flags & POOL_MAPPED == 0 || self.flags & POOL_EXISTS != 0)
            && (self.flags & BUFFER_SPAN_VALID == 0
                || self.flags & (BUFFER_GEOMETRY_VALID | POOL_EXISTS)
                    == (BUFFER_GEOMETRY_VALID | POOL_EXISTS))
    }
    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0u8; BYTES];
        b[..4].copy_from_slice(b"KGGW");
        b[4..6].copy_from_slice(&1u16.to_le_bytes());
        b[6..8].copy_from_slice(&(BYTES as u16).to_le_bytes());
        for (o, v) in [
            (8, self.status),
            (12, self.flags),
            (16, self.pid),
            (20, self.client),
            (24, self.xdg_surface),
            (28, self.key_serial),
            (48, self.peer_pid),
            (52, self.wl_surface),
            (56, self.toplevel),
            (60, self.window),
            (64, self.configured_serial),
            (68, self.acked_serial),
            (72, self.commit_count),
            (76, self.client_buffer_count),
            (80, self.client_pool_count),
            (84, self.pending_buffer),
            (88, self.current_buffer),
        ] {
            b[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
        for (o, v) in [
            (32, self.request_seq),
            (40, self.request_trace),
            (96, self.client_first_attach_ms),
            (104, self.client_first_ack_ms),
            (112, self.client_first_commit_ms),
            (120, self.snapshot_controller_ms),
        ] {
            b[o..o + 8].copy_from_slice(&v.to_le_bytes());
        }
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != BYTES
            || &b[..4] != b"KGGW"
            || b[4..6] != 1u16.to_le_bytes()
            || b[6..8] != (BYTES as u16).to_le_bytes()
            || b[92..96] != [0; 4]
        {
            return None;
        }
        let u = |o| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        let q = |o| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
        let v = Self {
            status: u(8),
            flags: u(12),
            pid: u(16),
            client: u(20),
            xdg_surface: u(24),
            key_serial: u(28),
            request_seq: q(32),
            request_trace: q(40),
            peer_pid: u(48),
            wl_surface: u(52),
            toplevel: u(56),
            window: u(60),
            configured_serial: u(64),
            acked_serial: u(68),
            commit_count: u(72),
            client_buffer_count: u(76),
            client_pool_count: u(80),
            pending_buffer: u(84),
            current_buffer: u(88),
            client_first_attach_ms: q(96),
            client_first_ack_ms: q(104),
            client_first_commit_ms: q(112),
            snapshot_controller_ms: q(120),
        };
        v.valid().then_some(v)
    }
}
