pub mod arp;
pub mod dhcp;
pub mod dns;
pub mod icmp;
pub mod ipv6;
pub mod tcp;
pub mod udp;

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_ARP: u16 = 0x0806;
const ETHERTYPE_IPV6: u16 = 0x86DD;
const IPPROTO_ICMP: u8 = 1;
const IPPROTO_TCP: u8 = 6;
const IPPROTO_ICMPV6: u8 = 58;
const ARP_HTYPE_ETHERNET: u16 = 1;
const ARP_PTYPE_IPV4: u16 = 0x0800;
const ARP_HLEN: u8 = 6;
const ARP_PLEN: u8 = 4;
const ARP_OP_REQUEST: u16 = 1;
const ARP_OP_REPLY: u16 = 2;

fn write_be16(buf: &mut [u8], value: u16) {
    buf[0] = (value >> 8) as u8;
    buf[1] = value as u8;
}

fn write_be32(buf: &mut [u8], value: u32) {
    buf[0] = (value >> 24) as u8;
    buf[1] = (value >> 16) as u8;
    buf[2] = (value >> 8) as u8;
    buf[3] = value as u8;
}

fn ipv4_checksum(header: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < header.len() {
        let word = ((header[i] as u16) << 8) | header[i + 1] as u16;
        sum = sum.wrapping_add(word as u32);
        i += 2;
    }
    if header.len() & 1 != 0 {
        sum = sum.wrapping_add((header[header.len() - 1] as u32) << 8);
    }
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn checksum_sum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    let mut i = 0;
    while i + 1 < data.len() {
        let word = ((data[i] as u16) << 8) | data[i + 1] as u16;
        sum = sum.wrapping_add(word as u32);
        i += 2;
    }
    if data.len() & 1 != 0 {
        sum = sum.wrapping_add((data[data.len() - 1] as u32) << 8);
    }
    sum
}

fn checksum_finalize(mut sum: u32) -> u16 {
    while (sum >> 16) != 0 {
        sum = (sum & 0xFFFF) + (sum >> 16);
    }
    !(sum as u16)
}

fn icmp_checksum(packet: &[u8]) -> u16 {
    ipv4_checksum(packet)
}

#[cfg(test)]
mod tests {
    use super::ipv4_checksum;
    use crate::net::{Ipv4Addr, MacAddr, UdpStatusReplyInput, build_udp_status_reply};

    #[test]
    fn ipv4_checksum_matches_known_vector() {
        let hdr: [u8; 20] = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        let sum = ipv4_checksum(&hdr);
        assert_eq!(sum, 0xb861);
    }

    #[test]
    fn build_udp_status_reply_layout() {
        let mut buf = [0u8; 1500];
        let src_mac = MacAddr([0, 1, 2, 3, 4, 5]);
        let dst_mac = MacAddr([0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]);
        let src_ip = Ipv4Addr([10, 0, 2, 15]);
        let dst_ip = Ipv4Addr([10, 0, 2, 2]);
        let payload = b"status?";
        let len = build_udp_status_reply(UdpStatusReplyInput {
            out: &mut buf,
            src_mac,
            dst_mac,
            src_ip,
            dst_ip,
            src_port: 10000,
            dst_port: 10000,
            payload,
        })
        .expect("build");
        assert!(len > 0);
        assert_eq!(&buf[0..6], &dst_mac.0);
        assert_eq!(&buf[6..12], &src_mac.0);
        assert_eq!(&buf[12..14], &[0x08, 0x00]);
    }
}
