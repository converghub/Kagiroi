use super::{
    ETHERTYPE_IPV4, checksum_finalize, checksum_sum, ipv4_checksum, write_be16, write_be32,
};
use crate::net::address::{Ipv4Addr, Ipv6Addr, MacAddr};

const IPPROTO_UDP: u8 = 17;

pub struct UdpStatusReplyInput<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
}

pub struct UdpDatagramInput<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
    pub ttl: u8,
}

pub struct UdpDatagramV6Input<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv6Addr,
    pub dst_ip: Ipv6Addr,
    pub src_port: u16,
    pub dst_port: u16,
    pub payload: &'a [u8],
    pub hop_limit: u8,
}

fn ipv4_udp_checksum(src_ip: Ipv4Addr, dst_ip: Ipv4Addr, udp_packet: &[u8]) -> u16 {
    let mut pseudo = [0u8; 12];
    pseudo[0..4].copy_from_slice(&src_ip.0);
    pseudo[4..8].copy_from_slice(&dst_ip.0);
    pseudo[9] = IPPROTO_UDP;
    write_be16(&mut pseudo[10..12], udp_packet.len() as u16);
    let csum = checksum_finalize(checksum_sum(&pseudo).wrapping_add(checksum_sum(udp_packet)));
    if csum == 0 { 0xffff } else { csum }
}

pub fn build_udp_status_reply(input: UdpStatusReplyInput<'_>) -> Option<usize> {
    let UdpStatusReplyInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        payload,
    } = input;
    build_udp_datagram(UdpDatagramInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        payload,
        ttl: 64,
    })
}

pub fn build_udp_datagram(input: UdpDatagramInput<'_>) -> Option<usize> {
    let UdpDatagramInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        payload,
        ttl,
    } = input;
    let total_len = 14 + 20 + 8 + payload.len();
    if out.len() < total_len {
        return None;
    }
    out[0..6].copy_from_slice(&dst_mac.0);
    out[6..12].copy_from_slice(&src_mac.0);
    write_be16(&mut out[12..14], ETHERTYPE_IPV4);
    let ip_base = 14;
    out[ip_base] = 0x45;
    out[ip_base + 1] = 0;
    write_be16(
        &mut out[ip_base + 2..ip_base + 4],
        (20 + 8 + payload.len()) as u16,
    );
    write_be16(&mut out[ip_base + 4..ip_base + 6], 0);
    write_be16(&mut out[ip_base + 6..ip_base + 8], 0x4000);
    out[ip_base + 8] = ttl;
    out[ip_base + 9] = 17;
    out[ip_base + 10] = 0;
    out[ip_base + 11] = 0;
    out[ip_base + 12..ip_base + 16].copy_from_slice(&src_ip.0);
    out[ip_base + 16..ip_base + 20].copy_from_slice(&dst_ip.0);
    let csum = ipv4_checksum(&out[ip_base..ip_base + 20]);
    write_be16(&mut out[ip_base + 10..ip_base + 12], csum);
    let udp_base = ip_base + 20;
    write_be16(&mut out[udp_base..udp_base + 2], src_port);
    write_be16(&mut out[udp_base + 2..udp_base + 4], dst_port);
    write_be16(
        &mut out[udp_base + 4..udp_base + 6],
        (8 + payload.len()) as u16,
    );
    write_be16(&mut out[udp_base + 6..udp_base + 8], 0);
    out[udp_base + 8..udp_base + 8 + payload.len()].copy_from_slice(payload);
    let udp_csum = ipv4_udp_checksum(src_ip, dst_ip, &out[udp_base..udp_base + 8 + payload.len()]);
    write_be16(&mut out[udp_base + 6..udp_base + 8], udp_csum);
    Some(total_len)
}

pub fn build_udp_datagram_v6(input: UdpDatagramV6Input<'_>) -> Option<usize> {
    let UdpDatagramV6Input {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        src_port,
        dst_port,
        payload,
        hop_limit,
    } = input;
    let udp_len = 8 + payload.len();
    let total_len = 14 + 40 + udp_len;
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
    write_be16(&mut out[ip_base + 4..ip_base + 6], udp_len as u16);
    out[ip_base + 6] = IPPROTO_UDP;
    out[ip_base + 7] = hop_limit;
    out[ip_base + 8..ip_base + 24].copy_from_slice(&src_ip.0);
    out[ip_base + 24..ip_base + 40].copy_from_slice(&dst_ip.0);
    let udp_base = ip_base + 40;
    write_be16(&mut out[udp_base..udp_base + 2], src_port);
    write_be16(&mut out[udp_base + 2..udp_base + 4], dst_port);
    write_be16(&mut out[udp_base + 4..udp_base + 6], udp_len as u16);
    out[udp_base + 6] = 0;
    out[udp_base + 7] = 0;
    if !payload.is_empty() {
        out[udp_base + 8..udp_base + 8 + payload.len()].copy_from_slice(payload);
    }
    let mut pseudo = [0u8; 40];
    pseudo[0..16].copy_from_slice(&src_ip.0);
    pseudo[16..32].copy_from_slice(&dst_ip.0);
    write_be32(&mut pseudo[32..36], udp_len as u32);
    pseudo[39] = IPPROTO_UDP;
    let sum = checksum_sum(&pseudo).wrapping_add(checksum_sum(&out[udp_base..udp_base + udp_len]));
    let csum = checksum_finalize(sum);
    write_be16(&mut out[udp_base + 6..udp_base + 8], csum);
    Some(total_len)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checksum_field(packet: &[u8], udp_base: usize) -> u16 {
        u16::from_be_bytes([packet[udp_base + 6], packet[udp_base + 7]])
    }

    #[test]
    fn build_udp_datagram_writes_ipv4_udp_checksum() {
        let mut buf = [0u8; 1500];
        let src_mac = MacAddr([0, 1, 2, 3, 4, 5]);
        let dst_mac = MacAddr([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        let src_ip = Ipv4Addr([10, 0, 2, 15]);
        let dst_ip = Ipv4Addr([10, 0, 2, 2]);
        let len = build_udp_datagram(UdpDatagramInput {
            out: &mut buf,
            src_mac,
            dst_mac,
            src_ip,
            dst_ip,
            src_port: 11000,
            dst_port: 53310,
            payload: br#"{"jsonrpc":"2.0"}"#,
            ttl: 64,
        })
        .expect("build");
        let udp_base = 14 + 20;
        let udp_packet = &buf[udp_base..len];

        assert_ne!(checksum_field(&buf, udp_base), 0);
        assert_eq!(ipv4_udp_checksum(src_ip, dst_ip, udp_packet), 0xffff);
    }

    #[test]
    fn build_udp_status_reply_writes_ipv4_udp_checksum() {
        let mut buf = [0u8; 1500];
        let src_mac = MacAddr([0, 1, 2, 3, 4, 5]);
        let dst_mac = MacAddr([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        let src_ip = Ipv4Addr([10, 0, 2, 15]);
        let dst_ip = Ipv4Addr([10, 0, 2, 2]);
        let len = build_udp_status_reply(UdpStatusReplyInput {
            out: &mut buf,
            src_mac,
            dst_mac,
            src_ip,
            dst_ip,
            src_port: 11000,
            dst_port: 53310,
            payload: b"status",
        })
        .expect("build");
        let udp_base = 14 + 20;
        let udp_packet = &buf[udp_base..len];

        assert_ne!(checksum_field(&buf, udp_base), 0);
        assert_eq!(ipv4_udp_checksum(src_ip, dst_ip, udp_packet), 0xffff);
    }
}
