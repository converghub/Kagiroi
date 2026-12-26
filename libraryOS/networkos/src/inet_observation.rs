//! Stage B4-2d, diagnostic: a libOS built to observe INET calls reports its
//! process's cumulative counts over the process's network connection
//! (`abi::net::NET_SOCK_OPCODE_INET_OBSERVATION_V1`). Each report becomes one
//! serial line naming the connection and its group's leader as the Kernel
//! stamped them; the host keeps each connection's last line before a moment.
//! The payload is copied and checked like any request's; nothing here grants,
//! refuses or changes a socket.
use abi::net::{INET_OBSERVATION_BYTES_V1, INET_OBSERVATION_VERSION_V1, InetObservationV1};
use alloc::string::String;
use core::fmt::Write;
use kagiroi_compat_rt::net_socket::NetSockRpcMsg;

/// Whether a request is an observation report.
pub(crate) fn is_report(req: &NetSockRpcMsg) -> bool {
    req.opcode == abi::net::NET_SOCK_OPCODE_INET_OBSERVATION_V1
}

/// The answer to a report, and its line when the report is well formed.
pub(crate) fn serve(
    connection: u64,
    leader: u32,
    req: &NetSockRpcMsg,
) -> (NetSockRpcMsg, Option<String>) {
    let mut resp = crate::connection::answer_to(req);
    let Some(snapshot) = snapshot(req) else {
        resp.errno = -(abi::errno::EINVAL as i32);
        return (resp, None);
    };
    (resp, Some(line(connection, leader, &snapshot)))
}

fn snapshot(req: &NetSockRpcMsg) -> Option<InetObservationV1> {
    if usize::from(req.payload_len) < INET_OBSERVATION_BYTES_V1 {
        return None;
    }
    // SAFETY: `payload` holds at least the value's bytes (checked above and by
    // its size); every bit pattern of the plain integers is valid.
    let snapshot =
        unsafe { core::ptr::read_unaligned(req.payload.as_ptr().cast::<InetObservationV1>()) };
    (snapshot.version == INET_OBSERVATION_VERSION_V1).then_some(snapshot)
}

/// One line: nonzero words only, the name in plain ASCII, and a wrapping sum
/// of every number in the line, so a line broken in transit is refused.
pub(crate) fn line(connection: u64, leader: u32, s: &InetObservationV1) -> String {
    let mut sum = 0u32;
    let mut out = String::new();
    let last = s.flags & 1;
    sum = sum.wrapping_add(last);
    let name: String = s
        .name
        .iter()
        .take_while(|&&b| b != 0)
        .map(|&b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-') {
                b as char
            } else {
                '_'
            }
        })
        .collect();
    let _ = write!(
        out,
        "[NET][inet_observe] conn={connection} leader={leader} name={} last={last}",
        if name.is_empty() { "-" } else { &name }
    );
    let mut sparse = |out: &mut String, key: &str, words: &[u32]| {
        let _ = write!(out, " {key}=");
        let mut first = true;
        for (i, &v) in words.iter().enumerate() {
            if v != 0 {
                let _ = write!(out, "{}{i}:{v}", if first { "" } else { "," });
                first = false;
                sum = sum.wrapping_add(v);
            }
        }
        if first {
            out.push('-');
        }
    };
    sparse(&mut out, "c", &s.calls);
    sparse(&mut out, "ts", &s.tcp_send_sizes);
    sparse(&mut out, "tr", &s.tcp_recv_sizes);
    sparse(&mut out, "o", &s.options);
    for (key, v) in [
        ("sf", s.send_flags),
        ("rf", s.recv_flags),
        ("pe", s.poll_events),
    ] {
        let _ = write!(out, " {key}={v:x}");
        sum = sum.wrapping_add(v);
    }
    let _ = write!(
        out,
        " sum={sum} role=diagnostic_fallback acceptance_eligible=false release_proof=false"
    );
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::net::inet_call as k;

    fn report(s: &InetObservationV1) -> NetSockRpcMsg {
        let mut req = NetSockRpcMsg {
            opcode: abi::net::NET_SOCK_OPCODE_INET_OBSERVATION_V1,
            req_id: 9,
            payload_len: INET_OBSERVATION_BYTES_V1 as u16,
            ..NetSockRpcMsg::default()
        };
        // SAFETY: a plain value's bytes.
        let bytes = unsafe {
            core::slice::from_raw_parts(
                (s as *const InetObservationV1).cast::<u8>(),
                INET_OBSERVATION_BYTES_V1,
            )
        };
        req.payload[..bytes.len()].copy_from_slice(bytes);
        req
    }

    #[test]
    fn a_report_becomes_one_line_of_its_nonzero_words_with_a_checked_sum() {
        let mut s = InetObservationV1 {
            flags: 1,
            send_flags: 0x4040,
            recv_flags: 0x2,
            poll_events: 0x5,
            ..InetObservationV1::default()
        };
        s.calls[k::SOCKET_STREAM4] = 3;
        s.calls[k::USE_FORK] = 7;
        s.tcp_recv_sizes[12] = 2;
        s.options[0] = 6 << 16 | 1;
        s.name[..22].copy_from_slice(b"chrome:NetworkService\x07");
        let (resp, line) = serve(5, 77, &report(&s));
        assert_eq!((resp.errno, resp.req_id, resp.payload_len), (0, 9, 0));
        let sum = 1u32 + 3 + 7 + 2 + (6 << 16 | 1) + 0x4040 + 0x2 + 0x5;
        assert_eq!(
            line.unwrap(),
            alloc::format!(
                "[NET][inet_observe] conn=5 leader=77 name=chrome:NetworkService_ last=1 c=0:3,35:7 ts=- tr=12:2 o=0:{} sf=4040 rf=2 pe=5 sum={sum} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                6 << 16 | 1
            )
        );
    }

    #[test]
    fn a_short_or_foreign_report_is_refused_without_a_line() {
        let s = InetObservationV1::default();
        let mut short = report(&s);
        short.payload_len -= 1;
        let mut foreign = report(&InetObservationV1 { version: 2, ..s });
        foreign.payload_len = INET_OBSERVATION_BYTES_V1 as u16;
        for req in [short, foreign] {
            let (resp, line) = serve(5, 77, &req);
            assert_eq!(resp.errno, -(abi::errno::EINVAL as i32));
            assert!(line.is_none());
        }
    }
}
