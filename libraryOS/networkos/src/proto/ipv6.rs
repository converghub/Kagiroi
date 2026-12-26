use super::{IPPROTO_ICMPV6, checksum_finalize, checksum_sum, write_be16, write_be32};
use crate::net::address::{Ipv6Addr, MacAddr};

/// RFC 4443 3.1: the packet that is quoted after the header could not be delivered.
pub const ICMPV6_TYPE_DEST_UNREACH: u8 = 1;
pub const ICMPV6_TYPE_RS: u8 = 133;
pub const ICMPV6_TYPE_RA: u8 = 134;
pub const ICMPV6_TYPE_NS: u8 = 135;
pub const ICMPV6_TYPE_NA: u8 = 136;

const ND_OPT_SOURCE_LLA: u8 = 1;
const ND_OPT_TARGET_LLA: u8 = 2;
const ND_OPT_PREFIX_INFO: u8 = 3;
const ND_OPT_RDNSS: u8 = 25;

#[derive(Clone, Copy, Debug, Default)]
pub struct Ipv6PrefixInfo {
    pub prefix: Ipv6Addr,
    pub prefix_len: u8,
    pub valid_lifetime: u32,
    pub preferred_lifetime: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Ipv6RaInfo {
    pub prefix: Ipv6PrefixInfo,
    pub has_prefix: bool,
    pub dns: [Ipv6Addr; 2],
    pub dns_count: u8,
}

pub struct Ipv6PacketInput<'a> {
    pub out: &'a mut [u8],
    pub src_mac: MacAddr,
    pub dst_mac: MacAddr,
    pub src_ip: Ipv6Addr,
    pub dst_ip: Ipv6Addr,
    pub next_header: u8,
    pub payload: &'a [u8],
    pub hop_limit: u8,
}

pub fn build_ipv6_packet(input: Ipv6PacketInput<'_>) -> Option<usize> {
    let Ipv6PacketInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        next_header,
        payload,
        hop_limit,
    } = input;
    let payload_len = payload.len();
    let total_len = 14 + 40 + payload_len;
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
    write_be16(&mut out[ip_base + 4..ip_base + 6], payload_len as u16);
    out[ip_base + 6] = next_header;
    out[ip_base + 7] = hop_limit;
    out[ip_base + 8..ip_base + 24].copy_from_slice(&src_ip.0);
    out[ip_base + 24..ip_base + 40].copy_from_slice(&dst_ip.0);
    if payload_len > 0 {
        out[ip_base + 40..ip_base + 40 + payload_len].copy_from_slice(payload);
    }
    Some(total_len)
}

fn icmpv6_checksum(src: Ipv6Addr, dst: Ipv6Addr, payload: &[u8]) -> u16 {
    let mut pseudo = [0u8; 40];
    pseudo[0..16].copy_from_slice(&src.0);
    pseudo[16..32].copy_from_slice(&dst.0);
    write_be32(&mut pseudo[32..36], payload.len() as u32);
    pseudo[39] = IPPROTO_ICMPV6;
    let sum = checksum_sum(&pseudo).wrapping_add(checksum_sum(payload));
    checksum_finalize(sum)
}

pub fn build_icmpv6_rs(
    out: &mut [u8],
    src_mac: MacAddr,
    dst_mac: MacAddr,
    src_ip: Ipv6Addr,
    dst_ip: Ipv6Addr,
) -> Option<usize> {
    let mut payload = [0u8; 32];
    payload[0] = ICMPV6_TYPE_RS;
    payload[1] = 0;
    payload[4..8].copy_from_slice(&[0, 0, 0, 0]);
    // Option: Source Link-Layer Address
    payload[8] = ND_OPT_SOURCE_LLA;
    payload[9] = 1;
    payload[10..16].copy_from_slice(&src_mac.0);
    let csum = icmpv6_checksum(src_ip, dst_ip, &payload[..16]);
    write_be16(&mut payload[2..4], csum);
    build_ipv6_packet(Ipv6PacketInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        next_header: IPPROTO_ICMPV6,
        payload: &payload[..16],
        hop_limit: 255,
    })
}

pub fn build_icmpv6_ns(
    out: &mut [u8],
    src_mac: MacAddr,
    dst_mac: MacAddr,
    src_ip: Ipv6Addr,
    dst_ip: Ipv6Addr,
    target: Ipv6Addr,
) -> Option<usize> {
    let mut payload = [0u8; 48];
    payload[0] = ICMPV6_TYPE_NS;
    payload[1] = 0;
    payload[4..8].copy_from_slice(&[0, 0, 0, 0]);
    payload[8..24].copy_from_slice(&target.0);
    payload[24] = ND_OPT_SOURCE_LLA;
    payload[25] = 1;
    payload[26..32].copy_from_slice(&src_mac.0);
    let csum = icmpv6_checksum(src_ip, dst_ip, &payload[..32]);
    write_be16(&mut payload[2..4], csum);
    build_ipv6_packet(Ipv6PacketInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        next_header: IPPROTO_ICMPV6,
        payload: &payload[..32],
        hop_limit: 255,
    })
}

pub fn build_icmpv6_na(
    out: &mut [u8],
    src_mac: MacAddr,
    dst_mac: MacAddr,
    src_ip: Ipv6Addr,
    dst_ip: Ipv6Addr,
    target: Ipv6Addr,
) -> Option<usize> {
    let mut payload = [0u8; 48];
    payload[0] = ICMPV6_TYPE_NA;
    payload[1] = 0;
    payload[4] = 0x60; // solicited + override
    payload[5..8].copy_from_slice(&[0, 0, 0]);
    payload[8..24].copy_from_slice(&target.0);
    payload[24] = ND_OPT_TARGET_LLA;
    payload[25] = 1;
    payload[26..32].copy_from_slice(&src_mac.0);
    let csum = icmpv6_checksum(src_ip, dst_ip, &payload[..32]);
    write_be16(&mut payload[2..4], csum);
    build_ipv6_packet(Ipv6PacketInput {
        out,
        src_mac,
        dst_mac,
        src_ip,
        dst_ip,
        next_header: IPPROTO_ICMPV6,
        payload: &payload[..32],
        hop_limit: 255,
    })
}

pub fn parse_router_advert(payload: &[u8]) -> Option<Ipv6RaInfo> {
    if payload.len() < 16 {
        return None;
    }
    if payload[0] != ICMPV6_TYPE_RA {
        return None;
    }
    let mut info = Ipv6RaInfo::default();
    let mut idx = 16;
    while idx + 2 <= payload.len() {
        let opt_type = payload[idx];
        let opt_len_units = payload[idx + 1] as usize;
        if opt_len_units == 0 {
            break;
        }
        let opt_len = opt_len_units * 8;
        if idx + opt_len > payload.len() {
            break;
        }
        if opt_type == ND_OPT_PREFIX_INFO && opt_len >= 32 {
            let prefix_len = payload[idx + 2];
            let valid_lifetime = u32::from_be_bytes([
                payload[idx + 4],
                payload[idx + 5],
                payload[idx + 6],
                payload[idx + 7],
            ]);
            let preferred_lifetime = u32::from_be_bytes([
                payload[idx + 8],
                payload[idx + 9],
                payload[idx + 10],
                payload[idx + 11],
            ]);
            let mut prefix = [0u8; 16];
            prefix.copy_from_slice(&payload[idx + 16..idx + 32]);
            if !info.has_prefix {
                info.has_prefix = true;
                info.prefix = Ipv6PrefixInfo {
                    prefix: Ipv6Addr(prefix),
                    prefix_len,
                    valid_lifetime,
                    preferred_lifetime,
                };
            }
        } else if opt_type == ND_OPT_RDNSS && opt_len >= 24 {
            let addr_bytes = opt_len.saturating_sub(8);
            let addr_count = addr_bytes / 16;
            let mut cur = idx + 8;
            for _ in 0..addr_count {
                if cur + 16 > idx + opt_len {
                    break;
                }
                if (info.dns_count as usize) >= info.dns.len() {
                    break;
                }
                let mut addr = [0u8; 16];
                addr.copy_from_slice(&payload[cur..cur + 16]);
                info.dns[info.dns_count as usize] = Ipv6Addr(addr);
                info.dns_count = info.dns_count.saturating_add(1);
                cur = cur.saturating_add(16);
            }
        }
        idx = idx.saturating_add(opt_len);
    }
    Some(info)
}
