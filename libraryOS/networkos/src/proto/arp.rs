use super::{
    ARP_HLEN, ARP_HTYPE_ETHERNET, ARP_OP_REPLY, ARP_OP_REQUEST, ARP_PLEN, ARP_PTYPE_IPV4,
    ETHERTYPE_ARP, write_be16,
};
use crate::net::address::{Ipv4Addr, MacAddr};

pub fn build_arp_reply(
    out: &mut [u8],
    sender_mac: MacAddr,
    sender_ip: Ipv4Addr,
    target_mac: MacAddr,
    target_ip: Ipv4Addr,
) -> Option<usize> {
    const LEN: usize = 14 + 28;
    if out.len() < LEN {
        return None;
    }
    out[0..6].copy_from_slice(&target_mac.0);
    out[6..12].copy_from_slice(&sender_mac.0);
    write_be16(&mut out[12..14], ETHERTYPE_ARP);
    write_be16(&mut out[14..16], ARP_HTYPE_ETHERNET);
    write_be16(&mut out[16..18], ARP_PTYPE_IPV4);
    out[18] = ARP_HLEN;
    out[19] = ARP_PLEN;
    write_be16(&mut out[20..22], ARP_OP_REPLY);
    out[22..28].copy_from_slice(&sender_mac.0);
    out[28..32].copy_from_slice(&sender_ip.0);
    out[32..38].copy_from_slice(&target_mac.0);
    out[38..42].copy_from_slice(&target_ip.0);
    Some(LEN)
}

pub fn build_arp_request(
    out: &mut [u8],
    sender_mac: MacAddr,
    sender_ip: Ipv4Addr,
    target_ip: Ipv4Addr,
) -> Option<usize> {
    const LEN: usize = 14 + 28;
    if out.len() < LEN {
        return None;
    }
    let target_mac = MacAddr([0; 6]);
    out[0..6].copy_from_slice(&MacAddr::BROADCAST.0);
    out[6..12].copy_from_slice(&sender_mac.0);
    write_be16(&mut out[12..14], ETHERTYPE_ARP);
    write_be16(&mut out[14..16], ARP_HTYPE_ETHERNET);
    write_be16(&mut out[16..18], ARP_PTYPE_IPV4);
    out[18] = ARP_HLEN;
    out[19] = ARP_PLEN;
    write_be16(&mut out[20..22], ARP_OP_REQUEST);
    out[22..28].copy_from_slice(&sender_mac.0);
    out[28..32].copy_from_slice(&sender_ip.0);
    out[32..38].copy_from_slice(&target_mac.0);
    out[38..42].copy_from_slice(&target_ip.0);
    Some(LEN)
}
