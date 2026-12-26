//! Linux AF_INET and AF_INET6 sockets as the libOS serves them (stage B4-2d):
//! the rules that need no Kernel or NetworkOS (the calls' arguments, the
//! socket addresses, the options), kept here so the host can test them. The
//! runtime is `image/inet.rs`.
//!
//! Every value is Linux's on AArch64. The answers follow what the Kernel's
//! INET path gave before stage B4-4 removed it, except where it departed
//! from Linux without a reason (named at each rule).

pub const AF_UNSPEC: u16 = 0;
pub const AF_INET: u64 = 2;
pub const AF_INET6: u64 = 10;
pub const SOCK_STREAM: u64 = 1;
pub const SOCK_DGRAM: u64 = 2;
pub const SOCK_NONBLOCK: u64 = 0x800;
pub const SOCK_CLOEXEC: u64 = 0x8_0000;
const SOCK_TYPE_MASK: u64 = 0xf;
pub const IPPROTO_IP: u64 = 0;
pub const IPPROTO_TCP: u64 = 6;
pub const IPPROTO_UDP: u64 = 17;

pub const SOL_SOCKET: u64 = 1;
pub const SO_REUSEADDR: u64 = 2;
pub const SO_TYPE: u64 = 3;
pub const SO_ERROR: u64 = 4;
pub const SO_SNDBUF: u64 = 7;
pub const SO_RCVBUF: u64 = 8;
pub const SO_KEEPALIVE: u64 = 9;
pub const SO_LINGER: u64 = 13;
pub const SO_PEERCRED: u64 = 17;
pub const SO_ACCEPTCONN: u64 = 30;
pub const SO_PROTOCOL: u64 = 38;
pub const SO_DOMAIN: u64 = 39;
pub const IP_RECVERR: u64 = 11;
pub const TCP_NODELAY: u64 = 1;
pub const TCP_KEEPIDLE: u64 = 4;
pub const TCP_KEEPINTVL: u64 = 5;
pub const TCP_KEEPCNT: u64 = 6;
pub const TCP_USER_TIMEOUT: u64 = 18;
/// What SO_SNDBUF and SO_RCVBUF report (the Kernel's stream capacity).
pub const BUFFER_BYTES: u32 = 256 * 1024;

pub const MSG_OOB: u64 = 0x1;
pub const MSG_PEEK: u64 = 0x2;
pub const MSG_DONTROUTE: u64 = 0x4;
pub const MSG_TRUNC: u64 = 0x20;
pub const MSG_DONTWAIT: u64 = 0x40;
pub const MSG_EOR: u64 = 0x80;
pub const MSG_WAITALL: u64 = 0x100;
pub const MSG_CONFIRM: u64 = 0x800;
pub const MSG_ERRQUEUE: u64 = 0x2000;
pub const MSG_NOSIGNAL: u64 = 0x4000;
pub const MSG_MORE: u64 = 0x8000;
pub const MSG_WAITFORONE: u64 = 0x1_0000;
pub const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;

pub const EPERM: i64 = 1;
pub const EBADF: i64 = 9;
pub const EAGAIN: i64 = 11;
pub const EFAULT: i64 = 14;
pub const EINVAL: i64 = 22;
pub const EBUSY: i64 = 16;
pub const EMFILE: i64 = 24;
pub const ENOTTY: i64 = 25;
pub const EPIPE: i64 = 32;
pub const EDESTADDRREQ: i64 = 89;
pub const ENOPROTOOPT: i64 = 92;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EOPNOTSUPP: i64 = 95;
pub const EAFNOSUPPORT: i64 = 97;
pub const ECONNRESET: i64 = 104;
pub const ENOBUFS: i64 = 105;
pub const EISCONN: i64 = 106;
pub const ENOTCONN: i64 = 107;
pub const EALREADY: i64 = 114;
pub const EINPROGRESS: i64 = 115;

/// The bytes of a `sockaddr_in` and a `sockaddr_in6`.
pub const SOCKADDR_IN: usize = 16;
pub const SOCKADDR_IN6: usize = 28;

/// What socket() makes: the family and the transport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kind {
    pub v6: bool,
    pub dgram: bool,
    pub nonblock: bool,
    pub cloexec: bool,
}

/// socket's arguments: `None` when the call is not for an AF_INET or
/// AF_INET6 socket (the Kernel answers it), else the socket or the error.
/// Flags other than SOCK_NONBLOCK and SOCK_CLOEXEC are EINVAL; a type other
/// than a stream or a datagram, or a protocol other than the type's, is
/// EPROTONOSUPPORT. The arguments are C ints: only their low 32 bits count.
pub const fn socket_request(domain: u64, ty: u64, protocol: u64) -> Option<Result<Kind, i64>> {
    let (domain, ty, protocol) = (
        domain as u32 as u64,
        ty as u32 as u64,
        protocol as u32 as u64,
    );
    if domain != AF_INET && domain != AF_INET6 {
        return None;
    }
    if ty & !(SOCK_TYPE_MASK | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return Some(Err(-EINVAL));
    }
    let base = ty & SOCK_TYPE_MASK;
    let dgram = match (base, protocol) {
        (SOCK_STREAM, IPPROTO_IP | IPPROTO_TCP) => false,
        (SOCK_DGRAM, IPPROTO_IP | IPPROTO_UDP) => true,
        _ => return Some(Err(-EPROTONOSUPPORT)),
    };
    Some(Ok(Kind {
        v6: domain == AF_INET6,
        dgram,
        nonblock: ty & SOCK_NONBLOCK != 0,
        cloexec: ty & SOCK_CLOEXEC != 0,
    }))
}

/// An INET address: IPv4 in the first 4 bytes of `ip` (`v6` false), or IPv6.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Addr {
    pub v6: bool,
    pub ip: [u8; 16],
    pub port: u16,
}

impl Addr {
    pub const fn v4(ip: [u8; 4], port: u16) -> Self {
        Self {
            v6: false,
            ip: [
                ip[0], ip[1], ip[2], ip[3], 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
            port,
        }
    }

    pub const fn v6(ip: [u8; 16], port: u16) -> Self {
        Self { v6: true, ip, port }
    }

    /// The unspecified address of a family, port zero.
    pub const fn any(v6: bool) -> Self {
        Self {
            v6,
            ip: [0; 16],
            port: 0,
        }
    }

    pub fn ip4(&self) -> [u8; 4] {
        [self.ip[0], self.ip[1], self.ip[2], self.ip[3]]
    }

    /// 127.0.0.0/8 (an IPv4 loopback stream is NetworkOS's local stream).
    pub fn is_loopback4(&self) -> bool {
        !self.v6 && self.ip[0] == 127
    }

    pub fn is_loopback6(&self) -> bool {
        self.v6 && self.ip == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]
    }

    /// The `sockaddr` bytes and their length.
    pub fn to_bytes(&self) -> ([u8; SOCKADDR_IN6], usize) {
        let mut out = [0u8; SOCKADDR_IN6];
        let port = self.port.to_be_bytes();
        out[2] = port[0];
        out[3] = port[1];
        if self.v6 {
            out[..2].copy_from_slice(&(AF_INET6 as u16).to_ne_bytes());
            out[8..24].copy_from_slice(&self.ip);
            (out, SOCKADDR_IN6)
        } else {
            out[..2].copy_from_slice(&(AF_INET as u16).to_ne_bytes());
            out[4..8].copy_from_slice(&self.ip[..4]);
            (out, SOCKADDR_IN)
        }
    }
}

/// What a `sockaddr` of `len` bytes names (`bytes` holds its first bytes,
/// at most `SOCKADDR_IN6`): the address, `Ok(None)` for AF_UNSPEC, or the
/// error. A length below the family's structure is EINVAL; a family other
/// than INET's is EAFNOSUPPORT. sin6_flowinfo and sin6_scope_id are not
/// kept.
pub fn parse_sockaddr(bytes: &[u8], len: usize) -> Result<Option<Addr>, i64> {
    if len < 2 || bytes.len() < 2 {
        return Err(-EINVAL);
    }
    let family = u16::from_ne_bytes([bytes[0], bytes[1]]);
    let port = |b: &[u8]| u16::from_be_bytes([b[2], b[3]]);
    match u64::from(family) {
        AF_INET => {
            if len < SOCKADDR_IN || bytes.len() < 8 {
                return Err(-EINVAL);
            }
            Ok(Some(Addr::v4(
                [bytes[4], bytes[5], bytes[6], bytes[7]],
                port(bytes),
            )))
        }
        AF_INET6 => {
            if len < SOCKADDR_IN6 || bytes.len() < 24 {
                return Err(-EINVAL);
            }
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&bytes[8..24]);
            Ok(Some(Addr::v6(ip, port(bytes))))
        }
        _ if family == AF_UNSPEC => Ok(None),
        _ => Err(-EAFNOSUPPORT),
    }
}

/// What a setsockopt does on an INET socket.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOption {
    /// An int option the socket keeps (it reports it back).
    Keep(Kept),
    /// SO_LINGER's 8 bytes, kept.
    Linger,
    /// Accepted with no effect: NetworkOS has no such knob.
    Ignore,
    /// ENOPROTOOPT.
    Refuse,
}

/// The int options a socket keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kept {
    ReuseAddr,
    KeepAlive,
    NoDelay,
}

/// setsockopt's (level, name) on a stream or a datagram socket. As the
/// Kernel's INET path: SO_REUSEADDR, SO_LINGER, SO_KEEPALIVE and the TCP
/// keep-alive, no-delay and user-timeout options on a stream; IP_RECVERR on
/// a datagram; SO_SNDBUF and SO_RCVBUF on both (no effect); the rest is
/// ENOPROTOOPT.
pub const fn set_option(dgram: bool, level: u64, name: u64) -> SetOption {
    let (level, name) = (level as u32 as u64, name as u32 as u64);
    match (level, name) {
        (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => SetOption::Ignore,
        (SOL_SOCKET, SO_REUSEADDR) if !dgram => SetOption::Keep(Kept::ReuseAddr),
        (SOL_SOCKET, SO_KEEPALIVE) if !dgram => SetOption::Keep(Kept::KeepAlive),
        (SOL_SOCKET, SO_LINGER) if !dgram => SetOption::Linger,
        (IPPROTO_TCP, TCP_NODELAY) if !dgram => SetOption::Keep(Kept::NoDelay),
        (IPPROTO_TCP, TCP_KEEPIDLE | TCP_KEEPINTVL | TCP_KEEPCNT | TCP_USER_TIMEOUT) if !dgram => {
            SetOption::Ignore
        }
        (IPPROTO_IP, IP_RECVERR) if dgram => SetOption::Ignore,
        _ => SetOption::Refuse,
    }
}

/// What a getsockopt answers on an INET socket, from the socket's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GetOption {
    /// An int value.
    Int(u32),
    /// The kept SO_LINGER bytes.
    Linger,
    /// SO_ERROR: the pending error, taken.
    Error,
    /// The value of a kept option.
    Kept(Kept),
    /// The errno.
    Fail(i64),
}

/// getsockopt's (level, name) for a socket of `kind`; `listening` for
/// SO_ACCEPTCONN. Beyond the Kernel's INET path (SO_TYPE, SO_ERROR, the
/// buffer sizes, SO_REUSEADDR and SO_LINGER of a stream, SO_PEERCRED's
/// ENOTCONN), SO_DOMAIN, SO_PROTOCOL, SO_ACCEPTCONN, SO_KEEPALIVE and
/// TCP_NODELAY answer as Linux does.
pub const fn get_option(
    v6: bool,
    dgram: bool,
    listening: bool,
    level: u64,
    name: u64,
) -> GetOption {
    let (level, name) = (level as u32 as u64, name as u32 as u64);
    match (level, name) {
        (SOL_SOCKET, SO_TYPE) => {
            GetOption::Int(if dgram { SOCK_DGRAM } else { SOCK_STREAM } as u32)
        }
        (SOL_SOCKET, SO_ERROR) => GetOption::Error,
        (SOL_SOCKET, SO_SNDBUF | SO_RCVBUF) => GetOption::Int(BUFFER_BYTES),
        (SOL_SOCKET, SO_DOMAIN) => GetOption::Int(if v6 { AF_INET6 } else { AF_INET } as u32),
        (SOL_SOCKET, SO_PROTOCOL) => {
            GetOption::Int(if dgram { IPPROTO_UDP } else { IPPROTO_TCP } as u32)
        }
        (SOL_SOCKET, SO_ACCEPTCONN) => GetOption::Int(listening as u32),
        (SOL_SOCKET, SO_PEERCRED) => GetOption::Fail(-ENOTCONN),
        (SOL_SOCKET, SO_REUSEADDR) if !dgram => GetOption::Kept(Kept::ReuseAddr),
        (SOL_SOCKET, SO_KEEPALIVE) if !dgram => GetOption::Kept(Kept::KeepAlive),
        (SOL_SOCKET, SO_LINGER) if !dgram => GetOption::Linger,
        (IPPROTO_TCP, TCP_NODELAY) if !dgram => GetOption::Kept(Kept::NoDelay),
        _ => GetOption::Fail(-ENOPROTOOPT),
    }
}

/// The flags of a sendmsg or sendmmsg (the Kernel's INET path checked
/// them): MSG_OOB is EOPNOTSUPP, an unknown flag EINVAL. sendto's flags are
/// not checked (as before).
pub const fn send_flags(flags: u64) -> Result<u64, i64> {
    let flags = (flags as u32 as u64) & !MSG_CMSG_CLOEXEC;
    if flags & MSG_OOB != 0 {
        return Err(-EOPNOTSUPP);
    }
    let known = MSG_DONTWAIT | MSG_NOSIGNAL | MSG_EOR | MSG_MORE | MSG_DONTROUTE | MSG_CONFIRM;
    if flags & !known != 0 {
        return Err(-EINVAL);
    }
    Ok(flags)
}

/// The flags of a recvmsg: MSG_ERRQUEUE and MSG_OOB are EOPNOTSUPP, an
/// unknown flag EINVAL. recvfrom's are not checked (as before).
pub const fn recv_flags(flags: u64) -> Result<u64, i64> {
    let flags = (flags as u32 as u64) & !MSG_CMSG_CLOEXEC;
    if flags & (MSG_ERRQUEUE | MSG_OOB) != 0 {
        return Err(-EOPNOTSUPP);
    }
    let known = MSG_DONTWAIT | MSG_PEEK | MSG_TRUNC | MSG_WAITALL;
    if flags & !known != 0 {
        return Err(-EINVAL);
    }
    Ok(flags)
}

/// How an address goes back to the application (getsockname, getpeername,
/// accept, recvfrom): `room` is the caller's `*addrlen` (a C int). The bytes
/// to copy (at most `room`), or EINVAL for a negative length. The caller
/// stores the full length in `*addrlen` (Linux truncates silently).
pub const fn address_copy(room: u32, len: usize) -> Result<usize, i64> {
    if room as i32 >= 0 {
        Ok(if (room as usize) < len {
            room as usize
        } else {
            len
        })
    } else {
        Err(-EINVAL)
    }
}

/// What a connect answers when NetworkOS made no socket for it (`errno`,
/// negative; zero: it named none). NetworkOS reports only that it has no
/// room for another socket (EBUSY); the Linux answer is chosen here. Never
/// EAGAIN: a non-blocking connect that answered EAGAIN is waited on by its
/// application, and no socket would ever become writable.
pub const fn connect_refused(errno: i64) -> i64 {
    match errno {
        0 => -ECONNRESET,
        e if e == -EBUSY || e == -EAGAIN => -ENOBUFS,
        e => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_networkos_has_no_room_for_is_enobufs_never_eagain() {
        assert_eq!(connect_refused(-EBUSY), -ENOBUFS);
        assert_eq!(connect_refused(-EAGAIN), -ENOBUFS);
        assert_eq!(connect_refused(0), -ECONNRESET);
        // A refusal NetworkOS names stays as it is.
        assert_eq!(connect_refused(-111), -111);
        assert_eq!(connect_refused(-EACCES_FOR_TEST), -EACCES_FOR_TEST);
    }
    const EACCES_FOR_TEST: i64 = 13;

    #[test]
    fn socket_takes_inet_streams_and_datagrams_only() {
        assert_eq!(socket_request(1, SOCK_STREAM, 0), None);
        let kind = socket_request(AF_INET6, SOCK_STREAM | SOCK_NONBLOCK | SOCK_CLOEXEC, 6);
        assert_eq!(
            kind,
            Some(Ok(Kind {
                v6: true,
                dgram: false,
                nonblock: true,
                cloexec: true
            }))
        );
        assert!(matches!(socket_request(AF_INET, SOCK_DGRAM, 17), Some(Ok(k)) if k.dgram && !k.v6));
        assert_eq!(
            socket_request(AF_INET, SOCK_STREAM, 17),
            Some(Err(-EPROTONOSUPPORT))
        );
        assert_eq!(socket_request(AF_INET, 3, 0), Some(Err(-EPROTONOSUPPORT)));
        assert_eq!(
            socket_request(AF_INET, SOCK_STREAM | 0x100, 0),
            Some(Err(-EINVAL))
        );
        // Only the low 32 bits of each argument count.
        assert!(matches!(
            socket_request(AF_INET | 1 << 32, SOCK_DGRAM, 0),
            Some(Ok(_))
        ));
    }

    #[test]
    fn socket_addresses_round_trip_and_short_or_foreign_ones_fail() {
        let a = Addr::v4([127, 0, 0, 1], 1455);
        let (bytes, len) = a.to_bytes();
        assert_eq!(len, SOCKADDR_IN);
        assert_eq!(&bytes[..4], &[2, 0, 0x05, 0xaf]);
        assert_eq!(parse_sockaddr(&bytes, len), Ok(Some(a)));
        assert!(a.is_loopback4() && !a.is_loopback6());
        assert_eq!(parse_sockaddr(&bytes, len - 1), Err(-EINVAL));
        let mut six = [0u8; 16];
        six[15] = 1;
        let b = Addr::v6(six, 443);
        let (bytes6, len6) = b.to_bytes();
        assert_eq!(len6, SOCKADDR_IN6);
        assert_eq!(parse_sockaddr(&bytes6, len6), Ok(Some(b)));
        assert!(b.is_loopback6());
        assert_eq!(parse_sockaddr(&bytes6, 24), Err(-EINVAL));
        assert_eq!(parse_sockaddr(&[0, 0, 0, 0], 16), Ok(None));
        assert_eq!(parse_sockaddr(&[1, 0, 0, 0], 16), Err(-EAFNOSUPPORT));
        assert_eq!(parse_sockaddr(&[2], 1), Err(-EINVAL));
        assert_eq!(Addr::any(true).to_bytes().1, SOCKADDR_IN6);
    }

    #[test]
    fn options_follow_the_kernel_path_with_linux_values_added() {
        assert_eq!(
            set_option(false, SOL_SOCKET, SO_REUSEADDR),
            SetOption::Keep(Kept::ReuseAddr)
        );
        assert_eq!(
            set_option(true, SOL_SOCKET, SO_REUSEADDR),
            SetOption::Refuse
        );
        assert_eq!(set_option(true, SOL_SOCKET, SO_RCVBUF), SetOption::Ignore);
        assert_eq!(
            set_option(false, IPPROTO_TCP, TCP_NODELAY),
            SetOption::Keep(Kept::NoDelay)
        );
        assert_eq!(
            set_option(true, IPPROTO_TCP, TCP_NODELAY),
            SetOption::Refuse
        );
        assert_eq!(set_option(true, IPPROTO_IP, IP_RECVERR), SetOption::Ignore);
        assert_eq!(set_option(false, IPPROTO_IP, IP_RECVERR), SetOption::Refuse);
        assert_eq!(set_option(false, SOL_SOCKET, SO_LINGER), SetOption::Linger);
        assert_eq!(
            get_option(false, true, false, SOL_SOCKET, SO_TYPE),
            GetOption::Int(2)
        );
        assert_eq!(
            get_option(true, false, false, SOL_SOCKET, SO_DOMAIN),
            GetOption::Int(10)
        );
        assert_eq!(
            get_option(false, false, true, SOL_SOCKET, SO_ACCEPTCONN),
            GetOption::Int(1)
        );
        assert_eq!(
            get_option(false, false, false, SOL_SOCKET, SO_ERROR),
            GetOption::Error
        );
        assert_eq!(
            get_option(false, false, false, SOL_SOCKET, SO_PEERCRED),
            GetOption::Fail(-ENOTCONN)
        );
        assert_eq!(
            get_option(false, false, false, IPPROTO_TCP, 11),
            GetOption::Fail(-ENOPROTOOPT)
        );
    }

    #[test]
    fn message_flags_and_address_copies() {
        assert_eq!(
            send_flags(MSG_NOSIGNAL | MSG_DONTWAIT),
            Ok(MSG_NOSIGNAL | MSG_DONTWAIT)
        );
        assert_eq!(send_flags(MSG_OOB), Err(-EOPNOTSUPP));
        assert_eq!(send_flags(MSG_PEEK), Err(-EINVAL));
        assert_eq!(send_flags(MSG_CMSG_CLOEXEC), Ok(0));
        assert_eq!(recv_flags(MSG_PEEK | MSG_TRUNC), Ok(MSG_PEEK | MSG_TRUNC));
        assert_eq!(recv_flags(MSG_ERRQUEUE), Err(-EOPNOTSUPP));
        assert_eq!(recv_flags(MSG_MORE), Err(-EINVAL));
        assert_eq!(address_copy(8, 16), Ok(8));
        assert_eq!(address_copy(64, 28), Ok(28));
        assert_eq!(address_copy(u32::MAX, 16), Err(-EINVAL));
    }
}
