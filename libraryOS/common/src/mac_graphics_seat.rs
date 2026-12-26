//! Fixed Mac native9 seat delivery. Positive socket writes are transport
//! facts; GTK parsing/behavior and GPU rendering require separate witnesses.
use crate::mac_graphics_gtk_surface::GtkSurfaceV1;
use sha2::{Digest, Sha256};

pub const NATIVE_MASK: u32 = (1 << 0) | (1 << 1) | (1 << 3) | (1 << 4) | (1 << 8);
pub const KEYBOARD_MASK: u32 = (1 << 0) | (1 << 1) | (1 << 3) | (1 << 4);
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtkSeatV1 {
    pub pid: u32,
    pub client_tag: u32,
    pub window_id: u32,
    pub surface_id: u32,
    pub focus_epoch: u64,
    pub keyboard_object: u32,
    pub pointer_object: u32,
    pub keymap_size: u32,
    pub native_count: u32,
    pub native_mask: u32,
    pub positive_writes: u32,
    pub sender_fd_closed: bool,
    pub keymap_digest: [u8; 32],
    pub input_digest: [u8; 32],
    pub before_surface_digest: [u8; 32],
    pub before_commit: u64,
    pub before_revision: u64,
    pub commit_at_delivery: u64,
    pub keymap_start: u64,
    pub keymap_end: u64,
    pub keymap_written_end: u64,
    pub focus_written_end: u64,
    pub native_start: u64,
    pub native_end: u64,
    pub native_written_end: u64,
    pub native_wire_digest: [u8; 32],
    /// 1 = actual pointer outside GTK; 2 = actual pointer inside GTK.
    pub pointer_route: u32,
    pub pointer_global_fixed: [i32; 2],
    pub target_rect: [i32; 4],
    pub helper_request_nonce: u64,
    pub helper_request_seq: u64,
    pub helper_request_trace: u64,
    pub helper_exit_status: i32,
    pub helper_outcome: crate::mac_graphics_keymap::OutcomeV1,
}
impl GtkSeatV1 {
    pub const BYTES: usize = 352 + crate::mac_graphics_keymap::OutcomeV1::BYTES;
    pub fn valid(&self) -> bool {
        abi::proc::is_dynamic_pid_v1(self.pid)
            && self.client_tag != 0
            && self.window_id != 0
            && self.surface_id != 0
            && self.focus_epoch != 0
            && self.keyboard_object != 0
            && self.pointer_object != 0
            && self.keyboard_object != self.pointer_object
            && (2..=65_536).contains(&self.keymap_size)
            && self.target_rect[2] > 0
            && self.target_rect[3] > 0
            && ((self.pointer_route == 1
                && !self.pointer_inside()
                && self.native_count == 4
                && self.native_mask == KEYBOARD_MASK)
                || (self.pointer_route == 2
                    && self.pointer_inside()
                    && self.native_count == 5
                    && self.native_mask == NATIVE_MASK))
            && self.positive_writes != 0
            && self.sender_fd_closed
            && self.helper_request_nonce != 0
            && self.helper_request_seq != 0
            && self.helper_request_trace != 0
            && self.helper_request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && self.helper_exit_status == 0
            && self.helper_outcome.valid()
            && self.helper_outcome.stage == crate::mac_graphics_keymap::StageV1::Complete
            && self.helper_outcome.request_nonce == self.helper_request_nonce
            && self.helper_outcome.helper_pid != self.pid
            && [
                self.keymap_digest,
                self.input_digest,
                self.before_surface_digest,
                self.native_wire_digest,
            ]
            .iter()
            .all(|d| *d != [0; 32])
            && self.before_commit != 0
            && self.before_revision != 0
            && self.commit_at_delivery >= self.before_commit
            && self.keymap_start.checked_add(16) == Some(self.keymap_end)
            && self.keymap_written_end >= self.keymap_end
            && self.focus_written_end >= self.keymap_written_end
            && self.native_start >= self.focus_written_end
            && self.native_end > self.native_start
            && self.native_written_end >= self.native_end
    }
    pub fn matches_keymap_scope(&self, scope: &crate::input_target_window::Scope) -> bool {
        let Some(request) = crate::mac_graphics_keymap::RequestV1::new(
            Sha256::digest(scope.encode()).into(),
            self.helper_request_nonce,
            self.pid,
            self.client_tag,
            self.keyboard_object,
            self.keymap_start,
        ) else {
            return false;
        };
        self.valid()
            && self.keymap_size == request.keymap_len
            && self.keymap_digest == request.keymap_digest
            && self.keymap_end == request.end
            && self.keymap_written_end >= request.end
            && self
                .helper_outcome
                .success(&request, self.helper_outcome.helper_pid)
    }
    fn pointer_inside(&self) -> bool {
        let [x, y, w, h] = self.target_rect;
        let [px, py] = self.pointer_global_fixed.map(i64::from);
        px >= i64::from(x) * 256
            && py >= i64::from(y) * 256
            && px < (i64::from(x) + i64::from(w)) * 256
            && py < (i64::from(y) + i64::from(h)) * 256
    }
    pub fn matches_before(&self, before: &GtkSurfaceV1) -> bool {
        self.valid()
            && before.valid()
            && (self.pid, self.client_tag, self.window_id, self.surface_id)
                == (
                    before.pid,
                    before.client_tag,
                    before.window_id,
                    before.surface_id,
                )
            && self.before_commit == before.commit_sequence
            && self.before_revision == before.owned_revision
            && self.before_surface_digest == <[u8; 32]>::from(Sha256::digest(before.encode()))
    }
    pub fn matches_after(&self, before: &GtkSurfaceV1, after: &GtkSurfaceV1) -> bool {
        self.matches_before(before)
            && after.valid()
            && after.same_source(before)
            && after.commit_sequence > self.commit_at_delivery
            && after.owned_revision > before.owned_revision
            && after.pixels_bgra_digest != before.pixels_bgra_digest
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..2].copy_from_slice(&2u16.to_le_bytes());
        b[2..4].copy_from_slice(&(Self::BYTES as u16).to_le_bytes());
        for (i, value) in [
            self.pid,
            self.client_tag,
            self.window_id,
            self.surface_id,
            self.keyboard_object,
            self.pointer_object,
            self.keymap_size,
            self.native_count,
            self.native_mask,
            self.positive_writes,
            u32::from(self.sender_fd_closed),
        ]
        .into_iter()
        .enumerate()
        {
            b[8 + i * 4..12 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        for (i, value) in [
            self.focus_epoch,
            self.before_commit,
            self.before_revision,
            self.commit_at_delivery,
            self.keymap_start,
            self.keymap_end,
            self.keymap_written_end,
            self.focus_written_end,
            self.native_start,
            self.native_end,
            self.native_written_end,
        ]
        .into_iter()
        .enumerate()
        {
            b[56 + i * 8..64 + i * 8].copy_from_slice(&value.to_le_bytes());
        }
        for (i, digest) in [
            self.keymap_digest,
            self.input_digest,
            self.before_surface_digest,
            self.native_wire_digest,
        ]
        .into_iter()
        .enumerate()
        {
            b[144 + i * 32..176 + i * 32].copy_from_slice(&digest);
        }
        b[272..276].copy_from_slice(&self.pointer_route.to_le_bytes());
        for (i, value) in self
            .pointer_global_fixed
            .into_iter()
            .chain(self.target_rect)
            .enumerate()
        {
            b[276 + i * 4..280 + i * 4].copy_from_slice(&value.to_le_bytes());
        }
        b[300..308].copy_from_slice(&self.helper_request_nonce.to_le_bytes());
        b[308..316].copy_from_slice(&self.helper_request_seq.to_le_bytes());
        b[316..324].copy_from_slice(&self.helper_request_trace.to_le_bytes());
        b[324..328].copy_from_slice(&self.helper_exit_status.to_le_bytes());
        b[352..].copy_from_slice(&self.helper_outcome.encode());
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..2] != 2u16.to_le_bytes()
            || b[2..4] != (Self::BYTES as u16).to_le_bytes()
            || b[4..8] != [0; 4]
            || b[52..56] != [0; 4]
            || b[328..352].iter().any(|v| *v != 0)
        {
            return None;
        }
        let w = |i: usize| u32::from_le_bytes(b[8 + i * 4..12 + i * 4].try_into().unwrap());
        let q = |i: usize| u64::from_le_bytes(b[56 + i * 8..64 + i * 8].try_into().unwrap());
        if w(10) > 1 {
            return None;
        }
        let value = Self {
            pid: w(0),
            client_tag: w(1),
            window_id: w(2),
            surface_id: w(3),
            keyboard_object: w(4),
            pointer_object: w(5),
            keymap_size: w(6),
            native_count: w(7),
            native_mask: w(8),
            positive_writes: w(9),
            sender_fd_closed: w(10) == 1,
            focus_epoch: q(0),
            before_commit: q(1),
            before_revision: q(2),
            commit_at_delivery: q(3),
            keymap_start: q(4),
            keymap_end: q(5),
            keymap_written_end: q(6),
            focus_written_end: q(7),
            native_start: q(8),
            native_end: q(9),
            native_written_end: q(10),
            keymap_digest: b[144..176].try_into().ok()?,
            input_digest: b[176..208].try_into().ok()?,
            before_surface_digest: b[208..240].try_into().ok()?,
            native_wire_digest: b[240..272].try_into().ok()?,
            pointer_route: u32::from_le_bytes(b[272..276].try_into().ok()?),
            pointer_global_fixed: [276, 280]
                .map(|at| i32::from_le_bytes(b[at..at + 4].try_into().unwrap())),
            target_rect: [284, 288, 292, 296]
                .map(|at| i32::from_le_bytes(b[at..at + 4].try_into().unwrap())),
            helper_request_nonce: u64::from_le_bytes(b[300..308].try_into().ok()?),
            helper_request_seq: u64::from_le_bytes(b[308..316].try_into().ok()?),
            helper_request_trace: u64::from_le_bytes(b[316..324].try_into().ok()?),
            helper_exit_status: i32::from_le_bytes(b[324..328].try_into().ok()?),
            helper_outcome: crate::mac_graphics_keymap::OutcomeV1::decode(&b[352..])?,
        };
        value.valid().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn before() -> GtkSurfaceV1 {
        use crate::mac_graphics_gtk_surface::{GTK_APP_ID, GTK_ENTRY_SHA256, ShmSpanV1};
        GtkSurfaceV1 {
            source_namespace: 3,
            pid: 4103,
            peer_pid: 4103,
            peer_uid: 1000,
            peer_gid: 1000,
            client_tag: 1,
            window_id: 360,
            surface_id: 15,
            xdg_surface_id: 16,
            toplevel_id: 17,
            buffer_id: 18,
            pool_id: 19,
            format: 0,
            span: ShmSpanV1 {
                offset: 0,
                width: 720,
                height: 480,
                stride: 2880,
                pool_len: 1382400,
            },
            configured_serial: 3,
            acked_serial: 3,
            commit_sequence: 2,
            owned_revision: 1,
            request_seq: 8,
            request_trace: 13,
            launch_digest: [1; 32],
            entry_digest: GTK_ENTRY_SHA256,
            pixels_bgra_digest: [2; 32],
            app_id_digest: Sha256::digest(GTK_APP_ID.as_bytes()).into(),
        }
    }
    fn seat() -> GtkSeatV1 {
        GtkSeatV1 {
            pid: 4103,
            client_tag: 1,
            window_id: 360,
            surface_id: 15,
            focus_epoch: 1,
            keyboard_object: 33,
            pointer_object: 34,
            keymap_size: 100,
            native_count: 4,
            native_mask: KEYBOARD_MASK,
            positive_writes: 9,
            sender_fd_closed: true,
            keymap_digest: [3; 32],
            input_digest: [4; 32],
            before_surface_digest: Sha256::digest(before().encode()).into(),
            before_commit: 2,
            before_revision: 1,
            commit_at_delivery: 2,
            keymap_start: 0,
            keymap_end: 16,
            keymap_written_end: 16,
            focus_written_end: 64,
            native_start: 64,
            native_end: 160,
            native_written_end: 160,
            native_wire_digest: [5; 32],
            pointer_route: 1,
            pointer_global_fixed: [320 * 256, 360 * 256],
            target_rect: [448, 120, 720, 480],
            helper_request_nonce: 1,
            helper_request_seq: 7,
            helper_request_trace: 11,
            helper_exit_status: 0,
            helper_outcome: crate::mac_graphics_keymap::OutcomeV1 {
                request_digest: [8; 32],
                helper_pid: 4104,
                stage: crate::mac_graphics_keymap::StageV1::Complete,
                attempted_mask: 255,
                control_peer_pid: 2,
                gtk_peer_pid: 4103,
                socket_fd: 4,
                keymap_fd: 5,
                control_fd: 3,
                request_nonce: 1,
                raw_results: [
                    0,
                    5,
                    crate::mac_graphics_keymap::US_KEYMAP.len() as i64,
                    0,
                    15,
                    16,
                    0,
                    0,
                ],
            },
        }
    }

    #[test]
    fn same_gtk_pid_cannot_be_its_own_keymap_owner_or_fake_exit_zero() {
        let mut value = seat();
        value.helper_outcome.helper_pid = value.pid;
        assert!(!value.valid());
        assert!(GtkSeatV1::decode(&value.encode()).is_none());
        let mut value = seat();
        value.helper_exit_status = 1;
        assert!(!value.valid());
        assert!(GtkSeatV1::decode(&value.encode()).is_none());
    }
    #[test]
    fn wire_preserves_outside_pointer_without_native_pointer_delivery() {
        let v = seat();
        assert!(v.valid());
        assert_eq!(GtkSeatV1::decode(&v.encode()), Some(v));
        for at in [0, 2, 4, 52, 300, 351] {
            let mut b = v.encode();
            b[at] ^= 0x40;
            assert!(GtkSeatV1::decode(&b).is_none(), "{at}");
        }
        assert!(
            !GtkSeatV1 {
                native_count: 5,
                native_mask: NATIVE_MASK,
                ..v
            }
            .valid()
        );
        assert!(
            !GtkSeatV1 {
                pointer_route: 2,
                ..v
            }
            .valid()
        );
        assert!(
            !GtkSeatV1 {
                native_written_end: v.native_end - 1,
                ..v
            }
            .valid()
        );
        assert!(
            !GtkSeatV1 {
                sender_fd_closed: false,
                ..v
            }
            .valid()
        );
        let inside = GtkSeatV1 {
            pointer_route: 2,
            target_rect: [280, 120, 720, 480],
            native_count: 5,
            native_mask: NATIVE_MASK,
            ..v
        };
        assert!(inside.valid());
    }
    #[test]
    fn transport_delivery_requires_separate_new_commit_revision_and_pixels() {
        let v = seat();
        let prior = before();
        assert!(v.matches_before(&prior));
        assert!(!v.matches_after(&prior, &prior));
        let mut after = prior;
        after.commit_sequence = 3;
        after.owned_revision = 2;
        assert!(!v.matches_after(&prior, &after));
        after.pixels_bgra_digest = [6; 32];
        assert!(v.matches_after(&prior, &after));
        after.client_tag += 1;
        assert!(!v.matches_after(&prior, &after));
        assert!(
            !GtkSeatV1 {
                commit_at_delivery: 3,
                ..v
            }
            .matches_after(
                &prior,
                &GtkSurfaceV1 {
                    commit_sequence: 3,
                    owned_revision: 2,
                    pixels_bgra_digest: [6; 32],
                    ..prior
                }
            )
        );
    }
}
