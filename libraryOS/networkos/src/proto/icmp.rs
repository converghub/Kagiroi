use super::{ETHERTYPE_IPV4, IPPROTO_ICMP, icmp_checksum, ipv4_checksum, write_be16};
use crate::net::address::{Ipv4Addr, MacAddr};

pub struct IcmpEchoRequestInput<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv4Addr,
    pub dst_ip: Ipv4Addr,
    pub ident: u16,
    pub seq: u16,
    pub payload: &'a [u8],
    pub ttl: u8,
}

pub fn build_icmp_echo_request(input: IcmpEchoRequestInput<'_>) -> Option<usize> {
    let IcmpEchoRequestInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        ident,
        seq,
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
    out[ip_base + 9] = IPPROTO_ICMP;
    out[ip_base + 10] = 0;
    out[ip_base + 11] = 0;
    out[ip_base + 12..ip_base + 16].copy_from_slice(&src_ip.0);
    out[ip_base + 16..ip_base + 20].copy_from_slice(&dst_ip.0);
    let ip_csum = ipv4_checksum(&out[ip_base..ip_base + 20]);
    write_be16(&mut out[ip_base + 10..ip_base + 12], ip_csum);
    let icmp_base = ip_base + 20;
    out[icmp_base] = 8;
    out[icmp_base + 1] = 0;
    write_be16(&mut out[icmp_base + 2..icmp_base + 4], 0);
    write_be16(&mut out[icmp_base + 4..icmp_base + 6], ident);
    write_be16(&mut out[icmp_base + 6..icmp_base + 8], seq);
    out[icmp_base + 8..icmp_base + 8 + payload.len()].copy_from_slice(payload);
    let csum = icmp_checksum(&out[icmp_base..icmp_base + 8 + payload.len()]);
    write_be16(&mut out[icmp_base + 2..icmp_base + 4], csum);
    Some(total_len)
}
