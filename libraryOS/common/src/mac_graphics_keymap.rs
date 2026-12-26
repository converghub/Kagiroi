//! Fixed keymap relay bytes and observations. No FD, process, renderer or
//! acceptance authority is created by this codec.
use sha2::{Digest, Sha256};

#[path = "mac_graphics_keymap_control.rs"]
pub mod control;
#[path = "mac_graphics_keymap_spawn.rs"]
pub mod spawn;

pub const US_KEYMAP: &[u8] = concat!(include_str!("dawn-us.xkb"), "\0").as_bytes();

pub const CONTROL_SOCKET_PATH: &str = "/run/user/0/kagiroi-gtk-keymap-relay-v1";
pub const KEYMAP_PACKET_BYTES: usize = 16;
pub const KEYMAP_SEALS: i64 = 0x0f;
pub const UNATTEMPTED: i64 = i64::MIN;

pub fn keymap_digest() -> [u8; 32] {
    Sha256::digest(US_KEYMAP).into()
}
pub fn helper_pid_valid(pid: u32) -> bool {
    abi::proc::is_dynamic_pid_v1(pid)
}

/// Non-consuming process observation after a bounded control-channel drain.
/// Error kinds are the observer API's classification, never reconstructed errno.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LifecycleV1 {
    pub request: RequestV1,
    pub request_seq: u64,
    pub request_trace: u64,
    pub helper_pid: u32,
    /// 1: waiting for control, 2: waiting for Outcome, 3: Outcome retained.
    pub phase: u32,
    /// 0: not queried, 1: no published exit, 2: actual exit, 3: observer error.
    pub observer_state: u32,
    pub exit_status: Option<i32>,
    pub observer_error: Option<crate::Error>,
}
impl LifecycleV1 {
    pub const BYTES: usize = 176;
    pub fn valid(&self) -> bool {
        self.request.valid()
            && helper_pid_valid(self.helper_pid)
            && self.helper_pid != self.request.gtk_pid
            && self.request_seq != 0
            && self.request_trace != 0
            && self.request_trace & !abi::spawn::SPAWN_TRACE_ID_VALUE_MASK == 0
            && matches!(self.phase, 1..=3)
            && match self.observer_state {
                0 | 1 => self.exit_status.is_none() && self.observer_error.is_none(),
                2 => self.exit_status.is_some_and(|v| v >= 0) && self.observer_error.is_none(),
                3 => self.exit_status.is_none() && self.observer_error.is_some(),
                _ => false,
            }
    }
    pub fn encode(self) -> Option<[u8; Self::BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; Self::BYTES];
        put16(&mut b, 0, 1);
        put16(&mut b, 2, Self::BYTES as u16);
        put32(&mut b, 4, self.phase);
        put32(&mut b, 8, self.helper_pid);
        put32(&mut b, 12, self.observer_state);
        put64(&mut b, 16, self.request_seq);
        put64(&mut b, 24, self.request_trace);
        b[32..36].copy_from_slice(&self.exit_status.unwrap_or(0).to_le_bytes());
        put32(
            &mut b,
            36,
            match self.observer_error {
                None => 0,
                Some(crate::Error::InvalidArgument) => 1,
                Some(crate::Error::PermissionDenied) => 2,
                Some(crate::Error::NotFound) => 3,
                Some(crate::Error::WouldBlock) => 4,
                Some(crate::Error::IOError) => 5,
            },
        );
        b[40..168].copy_from_slice(&self.request.encode());
        Some(b)
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || word16(b, 0) != 1
            || word16(b, 2) as usize != Self::BYTES
            || b[168..] != [0; 8]
        {
            return None;
        }
        let observer_state = word32(b, 12);
        if observer_state != 2 && word32(b, 32) != 0 {
            return None;
        }
        let observer_error = match word32(b, 36) {
            0 => None,
            1 => Some(crate::Error::InvalidArgument),
            2 => Some(crate::Error::PermissionDenied),
            3 => Some(crate::Error::NotFound),
            4 => Some(crate::Error::WouldBlock),
            5 => Some(crate::Error::IOError),
            _ => return None,
        };
        let value = Self {
            request: RequestV1::decode(&b[40..168])?,
            request_seq: word64(b, 16),
            request_trace: word64(b, 24),
            helper_pid: word32(b, 8),
            phase: word32(b, 4),
            observer_state,
            exit_status: (observer_state == 2)
                .then(|| i32::from_le_bytes(b[32..36].try_into().unwrap())),
            observer_error,
        };
        value.valid().then_some(value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestV1 {
    pub run_scope_digest: [u8; 32],
    pub request_nonce: u64,
    pub gtk_pid: u32,
    pub client_tag: u32,
    pub keyboard_object: u32,
    pub start: u64,
    pub end: u64,
    pub keymap_len: u32,
    pub keymap_digest: [u8; 32],
}
impl RequestV1 {
    pub const BYTES: usize = 128;
    pub fn new(
        run_scope_digest: [u8; 32],
        request_nonce: u64,
        gtk_pid: u32,
        client_tag: u32,
        keyboard_object: u32,
        start: u64,
    ) -> Option<Self> {
        let value = Self {
            run_scope_digest,
            request_nonce,
            gtk_pid,
            client_tag,
            keyboard_object,
            start,
            end: start.checked_add(KEYMAP_PACKET_BYTES as u64)?,
            keymap_len: US_KEYMAP.len() as u32,
            keymap_digest: keymap_digest(),
        };
        value.valid().then_some(value)
    }
    pub fn valid(&self) -> bool {
        self.run_scope_digest != [0; 32]
            && self.request_nonce != 0
            && abi::proc::is_dynamic_pid_v1(self.gtk_pid)
            && self.client_tag != 0
            && self.keyboard_object > 1
            && self.start % 4 == 0
            && self.start.checked_add(KEYMAP_PACKET_BYTES as u64) == Some(self.end)
            && self.keymap_len == US_KEYMAP.len() as u32
            && self.keymap_digest == keymap_digest()
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KMRQ");
        put16(&mut b, 4, 1);
        put16(&mut b, 6, Self::BYTES as u16);
        b[16..48].copy_from_slice(&self.run_scope_digest);
        put64(&mut b, 48, self.request_nonce);
        for (i, v) in [
            self.gtk_pid,
            self.client_tag,
            self.keyboard_object,
            self.keymap_len,
        ]
        .into_iter()
        .enumerate()
        {
            put32(&mut b, 56 + i * 4, v);
        }
        put64(&mut b, 72, self.start);
        put64(&mut b, 80, self.end);
        b[88..120].copy_from_slice(&self.keymap_digest);
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..4] != *b"KMRQ"
            || word16(b, 4) != 1
            || word16(b, 6) as usize != Self::BYTES
            || b[8..16] != [0; 8]
            || b[120..128] != [0; 8]
        {
            return None;
        }
        let value = Self {
            run_scope_digest: b[16..48].try_into().ok()?,
            request_nonce: word64(b, 48),
            gtk_pid: word32(b, 56),
            client_tag: word32(b, 60),
            keyboard_object: word32(b, 64),
            keymap_len: word32(b, 68),
            start: word64(b, 72),
            end: word64(b, 80),
            keymap_digest: b[88..120].try_into().ok()?,
        };
        value.valid().then_some(value)
    }
    pub fn digest(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(b"Kagiroi.Wayland.KeymapRelay.Request\0");
        h.update(1u32.to_le_bytes());
        h.update(self.encode());
        h.finalize().into()
    }
    pub fn packet(&self) -> Option<[u8; KEYMAP_PACKET_BYTES]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; KEYMAP_PACKET_BYTES];
        put32(&mut b, 0, self.keyboard_object);
        put32(&mut b, 4, (KEYMAP_PACKET_BYTES as u32) << 16);
        put32(&mut b, 8, 1);
        put32(&mut b, 12, self.keymap_len);
        Some(b)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum StageV1 {
    Complete = 0,
    Peer = 1,
    Create = 2,
    Write = 3,
    AddSeal = 4,
    GetSeal = 5,
    Send = 6,
    CloseKeymap = 7,
    CloseSocket = 8,
}
impl StageV1 {
    fn decode(v: u32) -> Option<Self> {
        Some(match v {
            0 => Self::Complete,
            1 => Self::Peer,
            2 => Self::Create,
            3 => Self::Write,
            4 => Self::AddSeal,
            5 => Self::GetSeal,
            6 => Self::Send,
            7 => Self::CloseKeymap,
            8 => Self::CloseSocket,
            _ => return None,
        })
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum RawStepV1 {
    Peer = 0,
    Create = 1,
    Write = 2,
    AddSeal = 3,
    GetSeal = 4,
    Send = 5,
    CloseKeymap = 6,
    CloseSocket = 7,
}

/// The last control-channel send/close are deliberately not self-witnessed in
/// this message. The controller must also observe the actual helper exit 0.
/// Closing the delegated socket closes only the helper's duplicated descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutcomeV1 {
    pub request_digest: [u8; 32],
    pub helper_pid: u32,
    pub stage: StageV1,
    pub attempted_mask: u32,
    pub control_peer_pid: u32,
    pub gtk_peer_pid: u32,
    pub socket_fd: i32,
    pub keymap_fd: i32,
    pub control_fd: i32,
    pub request_nonce: u64,
    pub raw_results: [i64; 8],
}
impl OutcomeV1 {
    pub const BYTES: usize = 160;
    pub fn new(request: &RequestV1, helper_pid: u32, control_fd: i32, socket_fd: i32) -> Self {
        Self {
            request_digest: request.digest(),
            helper_pid,
            stage: StageV1::Complete,
            attempted_mask: 0,
            control_peer_pid: crate::spawn_policy::DISPLAYOS_PID,
            gtk_peer_pid: 0,
            socket_fd,
            keymap_fd: -1,
            control_fd,
            request_nonce: request.request_nonce,
            raw_results: [UNATTEMPTED; 8],
        }
    }
    pub fn observe(&mut self, step: RawStepV1, result: i64) {
        self.attempted_mask |= 1 << step as usize;
        self.raw_results[step as usize] = result;
    }
    pub fn raw(&self, step: RawStepV1) -> Option<i64> {
        (self.attempted_mask & (1 << step as usize) != 0).then_some(self.raw_results[step as usize])
    }
    pub fn valid(&self) -> bool {
        self.request_digest != [0; 32]
            && self.request_nonce != 0
            && abi::proc::is_dynamic_pid_v1(self.helper_pid)
            && self.control_peer_pid == crate::spawn_policy::DISPLAYOS_PID
            && self.socket_fd >= 0
            && self.control_fd >= 0
            && self.control_fd != self.socket_fd
            && self.keymap_fd >= -1
            && (self.keymap_fd < 0
                || (self.keymap_fd != self.socket_fd && self.keymap_fd != self.control_fd))
            && self.attempted_mask & !0xff == 0
            && self.attempted_mask & 0x81 == 0x81
            && self
                .raw_results
                .iter()
                .enumerate()
                .all(|(i, r)| ((self.attempted_mask & (1 << i)) == 0) == (*r == UNATTEMPTED))
    }
    pub fn matches(&self, request: &RequestV1, helper_pid: u32) -> bool {
        if !self.valid()
            || !request.valid()
            || self.helper_pid != helper_pid
            || self.request_digest != request.digest()
            || self.request_nonce != request.request_nonce
        {
            return false;
        }
        let mut failure = None;
        if self.raw_results[0] != 0 || self.gtk_peer_pid != request.gtk_pid {
            failure = Some(StageV1::Peer);
        }
        let mut owned = false;
        for i in 1..=5 {
            if failure.is_some() {
                if self.raw_results[i] != UNATTEMPTED {
                    return false;
                }
                continue;
            }
            if self.raw_results[i] == UNATTEMPTED {
                return false;
            }
            let good = match i {
                1 => {
                    self.raw_results[i] >= 0
                        && self.raw_results[i] <= i32::MAX as i64
                        && self.raw_results[i] == i64::from(self.keymap_fd)
                }
                2 => self.raw_results[i] == i64::from(request.keymap_len),
                3 => self.raw_results[i] == 0,
                4 => self.raw_results[i] == KEYMAP_SEALS,
                5 => self.raw_results[i] == KEYMAP_PACKET_BYTES as i64,
                _ => unreachable!(),
            };
            if good && i == 1 {
                owned = true;
            }
            if !good {
                failure = Some(
                    [
                        StageV1::Create,
                        StageV1::Write,
                        StageV1::AddSeal,
                        StageV1::GetSeal,
                        StageV1::Send,
                    ][i - 1],
                );
            }
        }
        if owned {
            if self.raw_results[6] == UNATTEMPTED {
                return false;
            }
            if self.raw_results[6] != 0 {
                failure.get_or_insert(StageV1::CloseKeymap);
            }
        } else if self.keymap_fd != -1 || self.raw_results[6] != UNATTEMPTED {
            return false;
        }
        if self.raw_results[7] != 0 {
            failure.get_or_insert(StageV1::CloseSocket);
        }
        self.stage == failure.unwrap_or(StageV1::Complete)
    }
    pub fn success(&self, request: &RequestV1, helper_pid: u32) -> bool {
        self.matches(request, helper_pid) && self.stage == StageV1::Complete
    }
    pub fn encode(self) -> [u8; Self::BYTES] {
        let mut b = [0; Self::BYTES];
        b[..4].copy_from_slice(b"KMOU");
        put16(&mut b, 4, 1);
        put16(&mut b, 6, Self::BYTES as u16);
        b[16..48].copy_from_slice(&self.request_digest);
        for (i, v) in [
            self.helper_pid,
            self.stage as u32,
            self.attempted_mask,
            self.control_peer_pid,
            self.gtk_peer_pid,
            self.socket_fd as u32,
            self.keymap_fd as u32,
            self.control_fd as u32,
        ]
        .into_iter()
        .enumerate()
        {
            put32(&mut b, 48 + i * 4, v);
        }
        put64(&mut b, 80, self.request_nonce);
        for (i, v) in self.raw_results.into_iter().enumerate() {
            put64(&mut b, 96 + i * 8, v as u64);
        }
        b
    }
    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != Self::BYTES
            || b[..4] != *b"KMOU"
            || word16(b, 4) != 1
            || word16(b, 6) as usize != Self::BYTES
            || b[8..16] != [0; 8]
            || b[88..96] != [0; 8]
        {
            return None;
        }
        let v = Self {
            request_digest: b[16..48].try_into().ok()?,
            helper_pid: word32(b, 48),
            stage: StageV1::decode(word32(b, 52))?,
            attempted_mask: word32(b, 56),
            control_peer_pid: word32(b, 60),
            gtk_peer_pid: word32(b, 64),
            socket_fd: word32(b, 68) as i32,
            keymap_fd: word32(b, 72) as i32,
            control_fd: word32(b, 76) as i32,
            request_nonce: word64(b, 80),
            raw_results: core::array::from_fn(|i| word64(b, 96 + i * 8) as i64),
        };
        v.valid().then_some(v)
    }
}
fn put16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}
fn word16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes(b[o..o + 2].try_into().unwrap())
}
fn word32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn word64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request() -> RequestV1 {
        RequestV1::new([3; 32], 7, 4103, 1, 33, 16).unwrap()
    }
    fn complete() -> OutcomeV1 {
        let r = request();
        let mut o = OutcomeV1::new(&r, 4104, 3, 4);
        o.gtk_peer_pid = r.gtk_pid;
        o.keymap_fd = 5;
        for (i, v) in [0, 5, US_KEYMAP.len() as i64, 0, KEYMAP_SEALS, 16, 0, 0]
            .into_iter()
            .enumerate()
        {
            o.raw_results[i] = v;
        }
        o.attempted_mask = 0xff;
        o
    }
    #[test]
    fn fixed_keymap_request_packet_and_complete_outcome_bind_exactly() {
        let r = request();
        assert_eq!(RequestV1::decode(&r.encode()), Some(r));
        let p = r.packet().unwrap();
        assert_eq!(word32(&p, 0), 33);
        assert_eq!(word32(&p, 4), 16 << 16);
        assert_eq!(word32(&p, 8), 1);
        assert_eq!(word32(&p, 12), US_KEYMAP.len() as u32);
        assert_eq!(US_KEYMAP.last(), Some(&0));
        assert!(US_KEYMAP[..US_KEYMAP.len() - 1].iter().all(|b| *b != 0));
        let o = complete();
        assert_eq!(OutcomeV1::decode(&o.encode()), Some(o));
        assert!(o.success(&r, 4104));
        assert!(!o.matches(&r, 4105));
        let mut stale = r;
        stale.request_nonce += 1;
        assert!(!o.matches(&stale, 4104));
        stale = r;
        stale.run_scope_digest[0] ^= 1;
        assert!(!o.matches(&stale, 4104));
    }
    #[test]
    fn request_rejects_wrong_identity_size_digest_padding_and_overflow() {
        let good = request();
        for mode in 0..7 {
            let mut r = good;
            match mode {
                0 => r.gtk_pid = 2,
                1 => r.client_tag = 0,
                2 => r.keyboard_object = 1,
                3 => r.keymap_len -= 1,
                4 => r.keymap_digest[0] ^= 1,
                5 => r.end += 4,
                _ => {
                    r.start = u64::MAX - 15;
                    r.end = 0;
                }
            }
            assert!(RequestV1::decode(&r.encode()).is_none());
        }
        for at in [0, 4, 6, 8, 120] {
            let mut b = good.encode();
            b[at] ^= 0x80;
            assert!(RequestV1::decode(&b).is_none());
        }
        assert!(RequestV1::decode(&good.encode()[..127]).is_none());
        let mut extra = good.encode().to_vec();
        extra.push(0);
        assert!(RequestV1::decode(&extra).is_none());
    }
    #[test]
    fn outcome_rejects_missing_attempt_extra_unknown_stage_padding_and_false_close() {
        let r = request();
        let o = complete();
        for i in 0..8 {
            let mut bad = o;
            bad.attempted_mask ^= 1 << i;
            assert!(!bad.success(&r, 4104));
        }
        for at in [0, 4, 6, 8, 52, 88] {
            let mut b = o.encode();
            b[at] ^= 0x80;
            assert!(OutcomeV1::decode(&b).is_none());
        }
        let mut bad = o;
        bad.raw_results[6] = -4;
        assert!(!bad.success(&r, 4104));
        bad.stage = StageV1::CloseKeymap;
        assert!(bad.matches(&r, 4104));
        bad.raw_results[7] = -9;
        assert!(bad.matches(&r, 4104)); // keep the FIRST failure and both actual results
        assert_eq!(OutcomeV1::decode(&bad.encode()), Some(bad));
    }
    #[test]
    fn all_short_and_long_inputs_fail_without_accessing_outside_schema() {
        let b = [0; 161];
        for n in 0..=161 {
            assert!(RequestV1::decode(&b[..n]).is_none());
            assert!(OutcomeV1::decode(&b[..n]).is_none());
        }
    }
    #[test]
    fn lifecycle_preserves_raw_exit_and_distinguishes_missing_or_unavailable_observation() {
        let mut v = LifecycleV1 {
            request: request(),
            request_seq: 7,
            request_trace: 11,
            helper_pid: 4104,
            phase: 1,
            observer_state: 0,
            exit_status: None,
            observer_error: None,
        };
        for (state, status, error) in [
            (0, None, None),
            (1, None, None),
            (2, Some(0), None),
            (2, Some(65), None),
            (2, Some(65 << 8), None),
            (3, None, Some(crate::Error::PermissionDenied)),
            (3, None, Some(crate::Error::IOError)),
        ] {
            v.observer_state = state;
            v.exit_status = status;
            v.observer_error = error;
            assert_eq!(LifecycleV1::decode(&v.encode().unwrap()), Some(v));
        }
        v.observer_state = 2;
        v.exit_status = Some(0);
        v.observer_error = None;
        for (at, value) in [(0, 2), (4, 4), (12, 9), (36, 1), (168, 1)] {
            let mut b = v.encode().unwrap();
            b[at] = value;
            assert!(LifecycleV1::decode(&b).is_none(), "offset {at}");
        }
        v.helper_pid = v.request.gtk_pid;
        assert!(v.encode().is_none());
        v.helper_pid = 4104;
        v.exit_status = Some(-1);
        assert!(v.encode().is_none());
        v.exit_status = None;
        assert!(v.encode().is_none());
    }
}
