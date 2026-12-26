//! No host syscall effects. These models test the fixed relay contract only.
#[path = "../src/keymap_relay_effect.rs"]
mod effects;
#[path = "../src/keymap_relay_receive.rs"]
mod receive;
use effects::{ContextV1, KeymapEffectsV1, OnceV1};
use libos_common::mac_graphics_keymap::{self as c, RawStepV1 as S, RequestV1, StageV1};

struct Mock {
    results: [i64; 8],
    peer: u32,
    calls: Vec<(S, i32)>,
}
impl Mock {
    fn good() -> Self {
        Self {
            results: [
                0,
                5,
                c::US_KEYMAP.len() as i64,
                0,
                c::KEYMAP_SEALS,
                16,
                0,
                0,
            ],
            peer: 4103,
            calls: Vec::new(),
        }
    }
    fn result(&mut self, s: S, fd: i32) -> i64 {
        self.calls.push((s, fd));
        self.results[s as usize]
    }
}
impl KeymapEffectsV1 for Mock {
    fn gtk_peer(&mut self, fd: i32) -> (i64, u32) {
        (self.result(S::Peer, fd), self.peer)
    }
    fn create_fixed_keymap(&mut self) -> i64 {
        self.result(S::Create, -1)
    }
    fn write_fixed_keymap(&mut self, fd: i32) -> i64 {
        self.result(S::Write, fd)
    }
    fn add_fixed_seals(&mut self, fd: i32) -> i64 {
        self.result(S::AddSeal, fd)
    }
    fn get_seals(&mut self, fd: i32) -> i64 {
        self.result(S::GetSeal, fd)
    }
    fn send_keymap(&mut self, socket: i32, fd: i32, packet: &[u8; 16]) -> i64 {
        assert_eq!(socket, 4);
        assert_eq!(fd, 5);
        let mut expected = [0u8; 16];
        expected[..4].copy_from_slice(&33u32.to_le_bytes());
        expected[4..8].copy_from_slice(&(16u32 << 16).to_le_bytes());
        expected[8..12].copy_from_slice(&1u32.to_le_bytes());
        expected[12..16].copy_from_slice(&(c::US_KEYMAP.len() as u32).to_le_bytes());
        assert_eq!(*packet, expected);
        self.result(S::Send, socket)
    }
    fn close_sender(&mut self, fd: i32) -> i64 {
        self.result(
            if fd == 5 {
                S::CloseKeymap
            } else {
                assert_eq!(fd, 4);
                S::CloseSocket
            },
            fd,
        )
    }
}
fn request() -> RequestV1 {
    RequestV1::new([3; 32], 17, 4103, 1, 33, 32).unwrap()
}
fn context() -> ContextV1 {
    ContextV1 {
        helper_pid: 4104,
        control_peer_pid: 2,
        control_fd: 3,
        socket_fd: 4,
    }
}

#[test]
fn single_positive_write_and_both_closes_are_bound_before_success() {
    let mut mock = Mock::good();
    let mut once = OnceV1::default();
    let r = request();
    let o = once.execute(&r, context(), &mut mock).unwrap();
    assert!(o.success(&r, 4104));
    assert_eq!(o.attempted_mask, 0xff);
    assert_eq!(o.raw_results, mock.results);
    assert_eq!(
        mock.calls,
        [
            (S::Peer, 4),
            (S::Create, -1),
            (S::Write, 5),
            (S::AddSeal, 5),
            (S::GetSeal, 5),
            (S::Send, 4),
            (S::CloseKeymap, 5),
            (S::CloseSocket, 4)
        ]
    );
    assert_eq!(c::OutcomeV1::decode(&o.encode()), Some(o));
    assert!(once.execute(&r, context(), &mut mock).is_err());
    assert_eq!(mock.calls.len(), 8);
}
#[test]
fn partial_write_send_false_seals_and_unexpected_positive_close_never_succeed() {
    for (step, raw, stage) in [
        (2, 0, StageV1::Write),
        (2, c::US_KEYMAP.len() as i64 - 1, StageV1::Write),
        (3, 1, StageV1::AddSeal),
        (4, 7, StageV1::GetSeal),
        (5, 0, StageV1::Send),
        (5, 1, StageV1::Send),
        (5, 15, StageV1::Send),
        (5, 17, StageV1::Send),
        (6, 1, StageV1::CloseKeymap),
        (7, 1, StageV1::CloseSocket),
        (0, -9, StageV1::Peer),
        (1, -38, StageV1::Create),
        (2, -4, StageV1::Write),
        (3, -9, StageV1::AddSeal),
        (4, -9, StageV1::GetSeal),
        (5, -11, StageV1::Send),
        (6, -4, StageV1::CloseKeymap),
        (7, -4, StageV1::CloseSocket),
    ] {
        let mut m = Mock::good();
        m.results[step] = raw;
        let o = OnceV1::default()
            .execute(&request(), context(), &mut m)
            .unwrap();
        assert!(o.matches(&request(), 4104));
        assert_eq!(o.stage, stage);
        assert!(!o.success(&request(), 4104));
        assert!(raw >= 0 || o.raw_results[step] == raw);
        let calls = |step: S| m.calls.iter().filter(|(s, _)| *s == step).count();
        assert_eq!(calls(S::Send), usize::from(step >= 5));
        assert_eq!(calls(S::CloseKeymap), usize::from(step >= 2));
        assert_eq!(calls(S::CloseSocket), 1);
    }
}
#[test]
fn wrong_target_peer_and_fd_alias_never_create_or_send_keymap() {
    let mut m = Mock::good();
    m.peer = 4105;
    let o = OnceV1::default()
        .execute(&request(), context(), &mut m)
        .unwrap();
    assert!(o.matches(&request(), 4104));
    assert_eq!(o.stage, StageV1::Peer);
    assert_eq!(m.calls, [(S::Peer, 4), (S::CloseSocket, 4)]);
    for fd in [3, 4, i32::MAX as i64 + 1] {
        let mut m = Mock::good();
        m.results[1] = fd;
        let o = OnceV1::default()
            .execute(&request(), context(), &mut m)
            .unwrap();
        assert!(o.matches(&request(), 4104));
        assert_eq!(o.stage, StageV1::Create);
        assert_eq!(o.keymap_fd, -1);
        assert_eq!(
            m.calls,
            [(S::Peer, 4), (S::Create, -1), (S::CloseSocket, 4)]
        );
    }
}
#[test]
fn invalid_request_controller_or_helper_context_is_rejected_before_effect() {
    let mut bad = request();
    bad.request_nonce = 0;
    for (r, ctx) in [
        (bad, context()),
        (
            request(),
            ContextV1 {
                control_peer_pid: 4103,
                ..context()
            },
        ),
        (
            request(),
            ContextV1 {
                helper_pid: 2,
                ..context()
            },
        ),
        (
            request(),
            ContextV1 {
                socket_fd: 3,
                ..context()
            },
        ),
    ] {
        let mut m = Mock::good();
        let mut once = OnceV1::default();
        assert!(once.execute(&r, ctx, &mut m).is_err());
        assert!(m.calls.is_empty());
        assert!(once.execute(&request(), context(), &mut m).is_err());
        assert!(m.calls.is_empty());
    }
}
fn rights(fds: &[i32]) -> Vec<u8> {
    let len = 16 + fds.len() * 4;
    let mut b = vec![0; (len + 7) & !7];
    b[..8].copy_from_slice(&(len as u64).to_le_bytes());
    b[8..12].copy_from_slice(&1i32.to_le_bytes());
    b[12..16].copy_from_slice(&1i32.to_le_bytes());
    for (i, fd) in fds.iter().enumerate() {
        b[16 + i * 4..20 + i * 4].copy_from_slice(&fd.to_le_bytes());
    }
    b
}
#[test]
fn ancillary_exact_one_fd_and_padding_are_required_all_known_extras_remain_owned() {
    let b = rights(&[4]);
    let p = receive::parse_rights(0, &b);
    assert_eq!(p.sole(), Some(4));
    assert_eq!(p.known(), [4]);
    for n in 0..b.len() {
        assert!(receive::parse_rights(0, &b[..n]).sole().is_none());
    }
    for flags in [8, 1, 0x40000000] {
        let p = receive::parse_rights(flags, &b);
        assert!(p.sole().is_none());
        assert_eq!(p.known(), [4]);
    }
    let p = receive::parse_rights(0, &rights(&[4, 5]));
    assert!(p.sole().is_none());
    assert_eq!(p.known(), [4, 5]);
    let mut repeated = b.clone();
    repeated.extend_from_slice(&rights(&[5]));
    let p = receive::parse_rights(0, &repeated);
    assert!(p.sole().is_none());
    assert_eq!(p.known(), [4, 5]);
    let p = receive::parse_rights(0, &rights(&[4, 4]));
    assert!(p.sole().is_none());
    assert_eq!(p.known(), [4]);
    let mut padding = b.clone();
    padding[20] = 1;
    let p = receive::parse_rights(0, &padding);
    assert!(p.sole().is_none());
    assert_eq!(p.known(), [4]);
}
