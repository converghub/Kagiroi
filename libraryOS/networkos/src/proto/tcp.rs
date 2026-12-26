use super::{IPPROTO_TCP, checksum_finalize, checksum_sum, ipv4_checksum, write_be16, write_be32};
use crate::net::TCP_DEFAULT_WINDOW;
use crate::net::address::{Ipv4Addr, Ipv6Addr, MacAddr};

pub(crate) const IPV4_RECEIVE_MSS: u16 = 1460;
pub(crate) const IPV6_RECEIVE_MSS: u16 = 1440;

// Shift 5 represents the entire one-MiB ABI maximum exactly. A SYN's
// advertised window is always unscaled, including the peer's SYN-ACK.
pub(crate) const LOCAL_WINDOW_SHIFT: u8 = 5;

pub(crate) fn window_on_wire(available: u32, scaled: bool) -> (u16, u32) {
    let shift = if scaled { LOCAL_WINDOW_SHIFT } else { 0 };
    let wire = (available >> shift).min(u32::from(u16::MAX)) as u16;
    (wire, u32::from(wire) << shift)
}

/// Largest receive window the wire field can express on this connection.
pub(crate) fn window_limit(scaled: bool) -> u32 {
    window_on_wire(u32::MAX, scaled).1
}

pub(crate) const TCP_STREAM_BUFFER_LEN: usize = abi::net::NET_SOCK_MAX_PAYLOAD;

pub struct TcpSegmentInput<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u16,
    pub window: u16,
    pub payload: &'a [u8],
    pub ttl: u8,
}

pub struct TcpSegmentV6Input<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv6Addr,
    pub dst_ip: Ipv6Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub seq: u32,
    pub ack: u32,
    pub flags: u16,
    pub window: u16,
    pub payload: &'a [u8],
    pub hop_limit: u8,
}

pub fn build_tcp_segment(input: TcpSegmentInput<'_>) -> Option<usize> {
    let TcpSegmentInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        seq,
        ack,
        flags,
        window,
        payload,
        ttl,
    } = input;
    let opt_len = match flags & 0x12 {
        0x02 => 8,
        0x12 => 4,
        _ => 0,
    };
    let tcp_len = 20 + opt_len + payload.len();
    let total_len = 14 + 20 + tcp_len;
    if out.len() < total_len {
        return None;
    }
    out[0..6].copy_from_slice(&dst_mac.0);
    out[6..12].copy_from_slice(&src_mac.0);
    write_be16(&mut out[12..14], super::ETHERTYPE_IPV4);
    let ip_base = 14;
    out[ip_base] = 0x45;
    out[ip_base + 1] = 0;
    write_be16(&mut out[ip_base + 2..ip_base + 4], (20 + tcp_len) as u16);
    write_be16(&mut out[ip_base + 4..ip_base + 6], 0);
    write_be16(&mut out[ip_base + 6..ip_base + 8], 0x4000);
    out[ip_base + 8] = ttl;
    out[ip_base + 9] = IPPROTO_TCP;
    out[ip_base + 10] = 0;
    out[ip_base + 11] = 0;
    out[ip_base + 12..ip_base + 16].copy_from_slice(&src_ip.0);
    out[ip_base + 16..ip_base + 20].copy_from_slice(&dst_ip.0);
    let ip_csum = ipv4_checksum(&out[ip_base..ip_base + 20]);
    write_be16(&mut out[ip_base + 10..ip_base + 12], ip_csum);
    let tcp_base = ip_base + 20;
    write_be16(&mut out[tcp_base..tcp_base + 2], src_port);
    write_be16(&mut out[tcp_base + 2..tcp_base + 4], dst_port);
    write_be32(&mut out[tcp_base + 4..tcp_base + 8], seq);
    write_be32(&mut out[tcp_base + 8..tcp_base + 12], ack);
    let data_offset_words = ((20 + opt_len) / 4) as u8;
    let data_offset = data_offset_words << 4;
    out[tcp_base + 12] = data_offset;
    out[tcp_base + 13] = (flags & 0xFF) as u8;
    write_be16(&mut out[tcp_base + 14..tcp_base + 16], window);
    out[tcp_base + 16] = 0;
    out[tcp_base + 17] = 0;
    write_be16(&mut out[tcp_base + 18..tcp_base + 20], 0);
    if opt_len >= 4 {
        let opt_base = tcp_base + 20;
        out[opt_base] = 2;
        out[opt_base + 1] = 4;
        write_be16(&mut out[opt_base + 2..opt_base + 4], IPV4_RECEIVE_MSS);
        if opt_len == 8 {
            out[opt_base + 4..opt_base + 8].copy_from_slice(&[1, 3, 3, LOCAL_WINDOW_SHIFT]);
        }
    }
    if !payload.is_empty() {
        let payload_base = tcp_base + 20 + opt_len;
        out[payload_base..payload_base + payload.len()].copy_from_slice(payload);
    }
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&src_ip.0);
    pseudo[4..8].copy_from_slice(&dst_ip.0);
    pseudo[8] = 0;
    pseudo[9] = IPPROTO_TCP;
    write_be16(&mut pseudo[10..12], tcp_len as u16);
    let sum = checksum_sum(&pseudo).wrapping_add(checksum_sum(&out[tcp_base..tcp_base + tcp_len]));
    let tcp_csum = checksum_finalize(sum);
    write_be16(&mut out[tcp_base + 16..tcp_base + 18], tcp_csum);
    Some(total_len)
}

pub fn build_tcp_segment_v6(input: TcpSegmentV6Input<'_>) -> Option<usize> {
    let TcpSegmentV6Input {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        seq,
        ack,
        flags,
        window,
        payload,
        hop_limit,
    } = input;
    let opt_len = match flags & 0x12 {
        0x02 => 8,
        0x12 => 4,
        _ => 0,
    };
    let tcp_len = 20 + opt_len + payload.len();
    let total_len = 14 + 40 + tcp_len;
    if out.len() < total_len {
        return None;
    }
    out[0..6].copy_from_slice(&dst_mac.0);
    out[6..12].copy_from_slice(&src_mac.0);
    write_be16(&mut out[12..14], super::ETHERTYPE_IPV6);
    let ip_base = 14;
    out[ip_base] = 0x60;
    out[ip_base + 1] = 0;
    out[ip_base + 2] = 0;
    out[ip_base + 3] = 0;
    write_be16(&mut out[ip_base + 4..ip_base + 6], tcp_len as u16);
    out[ip_base + 6] = IPPROTO_TCP;
    out[ip_base + 7] = hop_limit;
    out[ip_base + 8..ip_base + 24].copy_from_slice(&src_ip.0);
    out[ip_base + 24..ip_base + 40].copy_from_slice(&dst_ip.0);
    let tcp_base = ip_base + 40;
    write_be16(&mut out[tcp_base..tcp_base + 2], src_port);
    write_be16(&mut out[tcp_base + 2..tcp_base + 4], dst_port);
    write_be32(&mut out[tcp_base + 4..tcp_base + 8], seq);
    write_be32(&mut out[tcp_base + 8..tcp_base + 12], ack);
    let data_offset_words = ((20 + opt_len) / 4) as u8;
    let data_offset = data_offset_words << 4;
    out[tcp_base + 12] = data_offset;
    out[tcp_base + 13] = (flags & 0xFF) as u8;
    write_be16(&mut out[tcp_base + 14..tcp_base + 16], window);
    out[tcp_base + 16] = 0;
    out[tcp_base + 17] = 0;
    write_be16(&mut out[tcp_base + 18..tcp_base + 20], 0);
    if opt_len >= 4 {
        let opt_base = tcp_base + 20;
        out[opt_base] = 2;
        out[opt_base + 1] = 4;
        write_be16(&mut out[opt_base + 2..opt_base + 4], IPV6_RECEIVE_MSS);
        if opt_len == 8 {
            out[opt_base + 4..opt_base + 8].copy_from_slice(&[1, 3, 3, LOCAL_WINDOW_SHIFT]);
        }
    }
    if !payload.is_empty() {
        let payload_base = tcp_base + 20 + opt_len;
        out[payload_base..payload_base + payload.len()].copy_from_slice(payload);
    }
    let mut pseudo = [0u8; 40];
    pseudo[0..16].copy_from_slice(&src_ip.0);
    pseudo[16..32].copy_from_slice(&dst_ip.0);
    write_be32(&mut pseudo[32..36], tcp_len as u32);
    pseudo[39] = IPPROTO_TCP;
    let sum = checksum_sum(&pseudo).wrapping_add(checksum_sum(&out[tcp_base..tcp_base + tcp_len]));
    let tcp_csum = checksum_finalize(sum);
    write_be16(&mut out[tcp_base + 16..tcp_base + 18], tcp_csum);
    Some(total_len)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TcpPhase {
    Closed,
    SynSent,
    Established,
    FinWait1,
    FinWait2,
    CloseWait,
    Closing,
    LastAck,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TcpError {
    Timeout,
    Reset,
    /// An ICMP destination-unreachable for the connection's SYN: the errno
    /// Linux gives a connect for that code (`unreachable_errno`).
    Unreachable(u16),
}

impl TcpError {
    /// The errno a connect or a receive reports for this error.
    pub(crate) fn errno(self) -> u16 {
        match self {
            TcpError::Timeout => abi::errno::ETIMEDOUT as u16,
            TcpError::Reset => abi::errno::ECONNRESET as u16,
            TcpError::Unreachable(errno) => errno,
        }
    }
}

/// Linux's connect errno for an ICMPv6 destination-unreachable `code`
/// (RFC 4443 3.1) received for a SYN: no route (0), administratively
/// prohibited (1), beyond the source's scope (2), address unreachable (3),
/// port unreachable (4); anything else is treated as host unreachable.
pub(crate) fn unreachable_errno(code: u8) -> u16 {
    match code {
        0 => ENETUNREACH,
        1 => abi::errno::EACCES as u16,
        4 => abi::errno::ECONNREFUSED as u16,
        _ => EHOSTUNREACH,
    }
}

/// Linux errnos `abi::errno` has no name for.
pub(crate) const ENETUNREACH: u16 = 101;
pub(crate) const EHOSTUNREACH: u16 = 113;

#[derive(Clone, Copy, Debug)]
pub(crate) struct TcpConn {
    pub(crate) phase: TcpPhase,
    pub(crate) local_port: u16,
    pub(crate) remote_ip: Ipv4Addr,
    pub(crate) remote_port: u16,
    pub(crate) seq_next: u32,
    pub(crate) ack_next: u32,
    pub(crate) peer_seq: u32,
    pub(crate) peer_window: u32,
    pub(crate) peer_shift: Option<u8>,
    pub(crate) recv_window: u16,
    pub(crate) send_inflight: bool,
    pub(crate) send_seq: u32,
    pub(crate) send_len: u16,
    pub(crate) send_buf: [u8; TCP_STREAM_BUFFER_LEN],
    pub(crate) recv_len: usize,
    pub(crate) fin_sent: bool,
    pub(crate) fin_seq: u32,
    pub(crate) fin_recv: bool,
    pub(crate) fin_recv_seq: u32,
    pub(crate) last_tx_ticks: u64,
    pub(crate) retries: u8,
    pub(crate) last_error: Option<TcpError>,
}

impl TcpConn {
    pub(crate) fn new() -> Self {
        Self {
            phase: TcpPhase::Closed,
            local_port: 0,
            remote_ip: Ipv4Addr([0; 4]),
            remote_port: 0,
            seq_next: 0,
            ack_next: 0,
            peer_seq: 0,
            peer_window: u32::from(TCP_DEFAULT_WINDOW),
            peer_shift: None,
            recv_window: TCP_DEFAULT_WINDOW,
            send_inflight: false,
            send_seq: 0,
            send_len: 0,
            send_buf: [0; TCP_STREAM_BUFFER_LEN],
            recv_len: 0,
            fin_sent: false,
            fin_seq: 0,
            fin_recv: false,
            fin_recv_seq: 0,
            last_tx_ticks: 0,
            retries: 0,
            last_error: None,
        }
    }
}

#[cfg(test)]
mod scaling_tests {
    use super::*;

    #[test]
    fn syn_windows_are_unscaled_and_established_advertisements_fit_actual_capacity() {
        let max = abi::net::stream::MAX_BYTES as u32;
        assert_eq!(window_on_wire(max, false), (65535, 65535));
        assert_eq!(window_on_wire(max, true), (32768, max));
        assert_eq!(window_on_wire(65536, true), (2048, 65536));
        assert_eq!(window_on_wire(63, true), (1, 32));
        assert_eq!(window_on_wire(0, true), (0, 0));
        assert_eq!(window_limit(false), 65535);
        assert_eq!(window_limit(true), 65535 << LOCAL_WINDOW_SHIFT);
    }

    #[test]
    fn outgoing_ip_syns_carry_both_options_and_data_packets_do_not() {
        for flags in [2, 0x10] {
            let mut packet = [0u8; 128];
            let n = build_tcp_segment(TcpSegmentInput {
                out: &mut packet,
                src_mac: MacAddr([1; 6]),
                dst_mac: MacAddr([2; 6]),
                src_ip: Ipv4Addr([10, 0, 2, 15]),
                dst_ip: Ipv4Addr([10, 0, 2, 2]),
                src_port: 23456,
                dst_port: 8080,
                seq: 8,
                ack: 0,
                flags,
                window: 65535,
                payload: &[],
                ttl: 64,
            })
            .unwrap();
            let tcp = 34;
            assert_eq!(n - tcp, if flags == 2 { 28 } else { 20 });
            assert_eq!(&packet[tcp + 14..tcp + 16], &[255, 255]);
            if flags == 2 {
                assert_eq!(
                    &packet[tcp + 20..n],
                    &[2, 4, 5, 180, 1, 3, 3, LOCAL_WINDOW_SHIFT]
                );
            }
            let n = build_tcp_segment_v6(TcpSegmentV6Input {
                out: &mut packet,
                src_mac: MacAddr([1; 6]),
                dst_mac: MacAddr([2; 6]),
                src_ip: Ipv6Addr([1; 16]),
                dst_ip: Ipv6Addr([2; 16]),
                src_port: 23456,
                dst_port: 8080,
                seq: 8,
                ack: 0,
                flags,
                window: 65535,
                payload: &[],
                hop_limit: 64,
            })
            .unwrap();
            let tcp = 54;
            assert_eq!(n - tcp, if flags == 2 { 28 } else { 20 });
            if flags == 2 {
                assert_eq!(
                    &packet[tcp + 20..n],
                    &[2, 4, 5, 160, 1, 3, 3, LOCAL_WINDOW_SHIFT]
                );
            }
        }
    }
}
