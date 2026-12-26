//! GTK source/owned-pixel observations. No pointers, process capability,
//! acceptance or renderer authority are carried on this diagnostic wire.
use sha2::{Digest, Sha256};

pub const GTK_APP_ID: &str = "org.gtk.Demo4";
pub const GTK_ENTRY_PATH: &str = "/usr/bin/gtk4-demo";
pub const GTK_ENTRY_SHA256: [u8; 32] = [
    0x18, 0xe9, 0x4f, 0x8a, 0xda, 0xad, 0xf4, 0x33, 0xd3, 0x41, 0x73, 0x08, 0x79, 0xe0, 0x8e, 0x6a,
    0xbb, 0x7e, 0x73, 0xf3, 0xa3, 0x3b, 0xea, 0xf5, 0x4b, 0x1c, 0xf5, 0xd0, 0x8c, 0xa2, 0x55, 0xac,
];

/// Display's one terminal query projection. A successful syscall can return
/// an inner `STATUS_NOT_OBSERVED`; that differs from never calling it.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GtkWaitQueryStateV1 {
    NotApplicable = 1,
    NotQueried = 2,
    Returned = 3,
    QueryFailed = 4,
    InvalidReply = 5,
    UnsupportedAbi = 6,
    AbiQueryUnavailable = 7,
}
impl GtkWaitQueryStateV1 {
    pub fn from_code(code: u32) -> Option<Self> {
        Some(match code {
            1 => Self::NotApplicable,
            2 => Self::NotQueried,
            3 => Self::Returned,
            4 => Self::QueryFailed,
            5 => Self::InvalidReply,
            6 => Self::UnsupportedAbi,
            7 => Self::AbiQueryUnavailable,
            _ => return None,
        })
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::NotApplicable => "not_applicable",
            Self::NotQueried => "not_queried",
            Self::Returned => "returned",
            Self::QueryFailed => "query_failed",
            Self::InvalidReply => "invalid_reply",
            Self::UnsupportedAbi => "unsupported_abi",
            Self::AbiQueryUnavailable => "abi_query_unavailable",
        }
    }
    /// Whether the target selector query ran, distinct from ABI metadata query.
    pub fn query_attempted(self) -> bool {
        matches!(
            self,
            Self::Returned | Self::QueryFailed | Self::InvalidReply
        )
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtkWaitGuardV1 {
    pub query_state: GtkWaitQueryStateV1,
    pub target_pid: u32,
    pub request_seq: u64,
    pub request_trace: u64,
    /// Actual target syscall result when `query_attempted()` is true; actual
    /// ABI metadata query result in `AbiQueryUnavailable`. Zero in other
    /// states is canonical absence, never a measured syscall result.
    pub syscall_result: i64,
    pub observation: Option<abi::dispatch_wait::DispatchWaitObservationV1>,
}
impl GtkWaitGuardV1 {
    pub const BYTES: usize = 48 + abi::dispatch_wait::BYTES;
    pub const fn not_applicable() -> Self {
        Self {
            query_state: GtkWaitQueryStateV1::NotApplicable,
            target_pid: 0,
            request_seq: 0,
            request_trace: 0,
            syscall_result: 0,
            observation: None,
        }
    }
    fn bound(
        query_state: GtkWaitQueryStateV1,
        target_pid: u32,
        request_seq: u64,
        request_trace: u64,
        syscall_result: i64,
        observation: Option<abi::dispatch_wait::DispatchWaitObservationV1>,
    ) -> Option<Self> {
        let value = Self {
            query_state,
            target_pid,
            request_seq,
            request_trace,
            syscall_result,
            observation,
        };
        value.valid().then_some(value)
    }
    pub fn not_queried(target_pid: u32, request_seq: u64, request_trace: u64) -> Option<Self> {
        Self::bound(
            GtkWaitQueryStateV1::NotQueried,
            target_pid,
            request_seq,
            request_trace,
            0,
            None,
        )
    }
    pub fn unsupported_abi(target_pid: u32, request_seq: u64, request_trace: u64) -> Option<Self> {
        Self::bound(
            GtkWaitQueryStateV1::UnsupportedAbi,
            target_pid,
            request_seq,
            request_trace,
            0,
            None,
        )
    }
    pub fn abi_query_unavailable(
        target_pid: u32,
        request_seq: u64,
        request_trace: u64,
        raw_abi_result: i64,
    ) -> Option<Self> {
        Self::bound(
            GtkWaitQueryStateV1::AbiQueryUnavailable,
            target_pid,
            request_seq,
            request_trace,
            raw_abi_result,
            None,
        )
    }
    pub fn from_query(
        target_pid: u32,
        request_seq: u64,
        request_trace: u64,
        syscall_result: i64,
        reply: &[u8],
    ) -> Option<Self> {
        use abi::dispatch_wait as d;
        let observation = if syscall_result == d::BYTES as i64 {
            d::DispatchWaitObservationV1::decode(reply).filter(|v| v.target_pid == target_pid)
        } else {
            None
        };
        let state = if syscall_result != d::BYTES as i64 {
            GtkWaitQueryStateV1::QueryFailed
        } else if observation.is_some() {
            GtkWaitQueryStateV1::Returned
        } else {
            GtkWaitQueryStateV1::InvalidReply
        };
        Self::bound(
            state,
            target_pid,
            request_seq,
            request_trace,
            syscall_result,
            observation,
        )
    }
    pub fn valid(&self) -> bool {
        if self.query_state == GtkWaitQueryStateV1::NotApplicable {
            return self.target_pid == 0
                && self.request_seq == 0
                && self.request_trace == 0
                && self.syscall_result == 0
                && self.observation.is_none();
        }
        if !abi::proc::is_dynamic_pid_v1(self.target_pid)
            || self.request_seq == 0
            || self.request_trace == 0
            || self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK != 0
        {
            return false;
        }
        match self.query_state {
            GtkWaitQueryStateV1::Returned => {
                self.syscall_result == abi::dispatch_wait::BYTES as i64
                    && self
                        .observation
                        .is_some_and(|v| v.valid() && v.target_pid == self.target_pid)
            }
            GtkWaitQueryStateV1::QueryFailed => {
                self.syscall_result != abi::dispatch_wait::BYTES as i64
                    && self.observation.is_none()
            }
            GtkWaitQueryStateV1::InvalidReply => {
                self.syscall_result == abi::dispatch_wait::BYTES as i64
                    && self.observation.is_none()
            }
            GtkWaitQueryStateV1::NotQueried | GtkWaitQueryStateV1::UnsupportedAbi => {
                self.syscall_result == 0 && self.observation.is_none()
            }
            GtkWaitQueryStateV1::AbiQueryUnavailable => self.observation.is_none(),
            GtkWaitQueryStateV1::NotApplicable => false,
        }
    }
    pub fn matches_binding(&self, pid: u32, request_seq: u64, request_trace: u64) -> bool {
        self.valid()
            && self.query_state != GtkWaitQueryStateV1::NotApplicable
            && self.target_pid == pid
            && self.request_seq == request_seq
            && self.request_trace == request_trace
    }
    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut bytes = [0; Self::BYTES];
        bytes[..2].copy_from_slice(&3u16.to_le_bytes());
        bytes[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        bytes[4..8].copy_from_slice(&(self.query_state as u32).to_le_bytes());
        bytes[8..12].copy_from_slice(&self.target_pid.to_le_bytes());
        bytes[16..24].copy_from_slice(&self.request_seq.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.request_trace.to_le_bytes());
        bytes[32..40].copy_from_slice(&self.syscall_result.to_le_bytes());
        if let Some(observation) = self.observation {
            bytes[40..40 + abi::dispatch_wait::BYTES].copy_from_slice(&observation.encode()?);
        }
        Some(bytes)
    }
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != Self::BYTES
            || bytes[..2] != 3u16.to_le_bytes()
            || bytes[2..4] != (Self::BYTES as u16).to_le_bytes()
            || bytes[12..16] != [0; 4]
            || bytes[40 + abi::dispatch_wait::BYTES..] != [0; 8]
        {
            return None;
        }
        let state =
            GtkWaitQueryStateV1::from_code(u32::from_le_bytes(bytes[4..8].try_into().ok()?))?;
        let observation = if state == GtkWaitQueryStateV1::Returned {
            Some(abi::dispatch_wait::DispatchWaitObservationV1::decode(
                &bytes[40..40 + abi::dispatch_wait::BYTES],
            )?)
        } else if bytes[40..40 + abi::dispatch_wait::BYTES] == [0; abi::dispatch_wait::BYTES] {
            None
        } else {
            return None;
        };
        Self::bound(
            state,
            u32::from_le_bytes(bytes[8..12].try_into().ok()?),
            u64::from_le_bytes(bytes[16..24].try_into().ok()?),
            u64::from_le_bytes(bytes[24..32].try_into().ok()?),
            i64::from_le_bytes(bytes[32..40].try_into().ok()?),
            observation,
        )
    }
}

/// The display of the fixed GTK graphics workloads. Their records are
/// compared with references captured at this size, so a client buffer is
/// bounded by it and the profiles refuse to run at any other size.
pub const REFERENCE_DISPLAY: crate::display_size::DisplaySize =
    crate::display_size::DisplaySize::DEFAULT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShmSpanV1 {
    pub offset: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pool_len: u64,
}
impl ShmSpanV1 {
    pub fn valid(self) -> bool {
        REFERENCE_DISPLAY.admits(self.width, self.height)
            && self.offset % 4 == 0
            && self.stride % 4 == 0
            && self
                .width
                .checked_mul(4)
                .is_some_and(|row| row <= self.stride)
            && u64::from(self.stride)
                .checked_mul(u64::from(self.height))
                .and_then(|bytes| bytes.checked_add(u64::from(self.offset)))
                .is_some_and(|end| end <= self.pool_len)
            && self.pool_len <= 256 * 1024 * 1024
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtkSurfaceV1 {
    pub source_namespace: u32,
    pub pid: u32,
    pub client_tag: u32,
    pub peer_pid: u32,
    pub peer_uid: u32,
    pub peer_gid: u32,
    pub window_id: u32,
    pub surface_id: u32,
    pub xdg_surface_id: u32,
    pub toplevel_id: u32,
    pub buffer_id: u32,
    pub pool_id: u32,
    pub format: u32,
    pub span: ShmSpanV1,
    pub configured_serial: u32,
    pub acked_serial: u32,
    pub commit_sequence: u64,
    pub owned_revision: u64,
    pub request_seq: u64,
    pub request_trace: u64,
    pub launch_digest: [u8; 32],
    pub entry_digest: [u8; 32],
    pub pixels_bgra_digest: [u8; 32],
    pub app_id_digest: [u8; 32],
}
impl GtkSurfaceV1 {
    pub const BYTES: usize = 256;
    pub fn valid(&self) -> bool {
        self.source_namespace == crate::spawn_policy::USER_NAMESPACE_OCI_STAGING_ID
            && abi::proc::is_dynamic_pid_v1(self.pid)
            && self.peer_pid == self.pid
            && self.client_tag != 0
            && self.window_id != 0
            && self.window_id <= u16::MAX as u32
            && [
                self.surface_id,
                self.xdg_surface_id,
                self.toplevel_id,
                self.buffer_id,
                self.pool_id,
            ]
            .iter()
            .all(|v| *v != 0)
            && matches!(self.format, 0 | 1)
            && self.span.valid()
            && self.configured_serial != 0
            && self.configured_serial == self.acked_serial
            && self.commit_sequence != 0
            && self.owned_revision != 0
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && self.launch_digest != [0; 32]
            && self.entry_digest == GTK_ENTRY_SHA256
            && self.pixels_bgra_digest != [0; 32]
            && self.app_id_digest == <[u8; 32]>::from(Sha256::digest(GTK_APP_ID.as_bytes()))
    }
    pub fn same_source(&self, other: &Self) -> bool {
        self.pid == other.pid
            && self.client_tag == other.client_tag
            && self.window_id == other.window_id
            && self.surface_id == other.surface_id
            && self.xdg_surface_id == other.xdg_surface_id
            && self.toplevel_id == other.toplevel_id
            && self.request_seq == other.request_seq
            && self.request_trace == other.request_trace
            && self.source_namespace == other.source_namespace
            && self.launch_digest == other.launch_digest
            && self.entry_digest == other.entry_digest
            && self.app_id_digest == other.app_id_digest
            && self.peer_pid == other.peer_pid
            && self.peer_uid == other.peer_uid
            && self.peer_gid == other.peer_gid
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..2].copy_from_slice(&1u16.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        let words = [
            self.source_namespace,
            self.pid,
            self.client_tag,
            self.peer_pid,
            self.peer_uid,
            self.peer_gid,
            self.window_id,
            self.surface_id,
            self.xdg_surface_id,
            self.toplevel_id,
            self.buffer_id,
            self.pool_id,
            self.format,
            self.span.offset,
            self.span.width,
            self.span.height,
            self.span.stride,
            self.configured_serial,
            self.acked_serial,
        ];
        for (i, v) in words.into_iter().enumerate() {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in [
            self.span.pool_len,
            self.commit_sequence,
            self.owned_revision,
            self.request_seq,
            self.request_trace,
        ]
        .into_iter()
        .enumerate()
        {
            b[88 + i * 8..96 + i * 8].copy_from_slice(&v.to_le_bytes());
        }
        for (i, v) in [
            self.launch_digest,
            self.entry_digest,
            self.pixels_bgra_digest,
            self.app_id_digest,
        ]
        .into_iter()
        .enumerate()
        {
            b[128 + i * 32..160 + i * 32].copy_from_slice(&v);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..2] != 1u16.to_le_bytes()
            || b[2..4] != (Self::BYTES as u16).to_le_bytes()
            || b[4..8] != [0; 4]
            || b[84..88] != [0; 4]
        {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(b[8 + i * 4..12 + i * 4].try_into().unwrap());
        let q = |i: usize| u64::from_le_bytes(b[88 + i * 8..96 + i * 8].try_into().unwrap());
        let d = |i: usize| <[u8; 32]>::try_from(&b[128 + i * 32..160 + i * 32]).unwrap();
        let v = Self {
            source_namespace: w(0),
            pid: w(1),
            client_tag: w(2),
            peer_pid: w(3),
            peer_uid: w(4),
            peer_gid: w(5),
            window_id: w(6),
            surface_id: w(7),
            xdg_surface_id: w(8),
            toplevel_id: w(9),
            buffer_id: w(10),
            pool_id: w(11),
            format: w(12),
            span: ShmSpanV1 {
                offset: w(13),
                width: w(14),
                height: w(15),
                stride: w(16),
                pool_len: q(0),
            },
            configured_serial: w(17),
            acked_serial: w(18),
            commit_sequence: q(1),
            owned_revision: q(2),
            request_seq: q(3),
            request_trace: q(4),
            launch_digest: d(0),
            entry_digest: d(1),
            pixels_bgra_digest: d(2),
            app_id_digest: d(3),
        };
        v.valid().then_some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn receipt() -> GtkSurfaceV1 {
        GtkSurfaceV1 {
            source_namespace: 3,
            pid: 4103,
            client_tag: 1,
            peer_pid: 4103,
            peer_uid: 1000,
            peer_gid: 1000,
            window_id: 0x5000,
            surface_id: 11,
            xdg_surface_id: 12,
            toplevel_id: 13,
            buffer_id: 14,
            pool_id: 15,
            format: 0,
            span: ShmSpanV1 {
                offset: 16,
                width: 2,
                height: 2,
                stride: 16,
                pool_len: 48,
            },
            configured_serial: 7,
            acked_serial: 7,
            commit_sequence: 2,
            owned_revision: 1,
            request_seq: 8,
            request_trace: 13,
            launch_digest: [3; 32],
            entry_digest: GTK_ENTRY_SHA256,
            pixels_bgra_digest: [4; 32],
            app_id_digest: Sha256::digest(GTK_APP_ID.as_bytes()).into(),
        }
    }
    #[test]
    fn receipt_requires_actual_peer_configure_ack_span_and_fixed_entry_app() {
        let v = receipt();
        assert!(v.valid());
        assert_eq!(GtkSurfaceV1::decode(&v.encode()), Some(v));
        for mutate in 0..11 {
            let mut v = receipt();
            match mutate {
                0 => v.peer_pid += 1,
                1 => v.pid = 2,
                2 => v.source_namespace = 0,
                3 => v.acked_serial += 1,
                4 => v.span.stride = 4,
                5 => v.span.pool_len = 47,
                6 => v.span.offset = 1,
                7 => v.app_id_digest[0] ^= 1,
                8 => v.entry_digest[0] ^= 1,
                9 => v.owned_revision = 0,
                _ => v.request_seq = 0,
            }
            assert!(!v.valid(), "case {mutate}");
        }
        for at in [0, 2, 4, 84] {
            let mut b = v.encode();
            b[at] ^= 0x80;
            assert!(GtkSurfaceV1::decode(&b).is_none());
        }
    }
    #[test]
    fn buffer_and_pool_replacement_keep_source_but_wrong_owner_or_toplevel_do_not() {
        let v = receipt();
        let mut next = v;
        next.buffer_id += 2;
        next.pool_id += 2;
        next.commit_sequence += 1;
        next.owned_revision += 1;
        assert!(next.valid() && next.same_source(&v));
        next.client_tag += 1;
        assert!(!next.same_source(&v));
        next = v;
        next.toplevel_id += 1;
        assert!(!next.same_source(&v));
        next = v;
        next.peer_uid += 1;
        assert!(!next.same_source(&v));
        let span = v.span;
        // No destroyed-pool state participates in span admission: live
        // buffers remain valid while the existing owner retains the mapping.
        assert!(span.valid());
        assert!(
            !ShmSpanV1 {
                width: 1281,
                ..span
            }
            .valid()
        );
        assert!(
            !ShmSpanV1 {
                height: 721,
                ..span
            }
            .valid()
        );
        assert!(
            !ShmSpanV1 {
                stride: u32::MAX - 3,
                ..span
            }
            .valid()
        );
    }
}
