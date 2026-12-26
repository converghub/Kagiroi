#![allow(dead_code)]
#![allow(unused_imports)]

pub mod address;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod connection_local;
pub(crate) mod local_tcp;
pub mod policy;
pub mod socket;

pub use address::{Ipv4Addr, Ipv6Addr, MacAddr};
pub(crate) use policy::{NamespaceRoute, NetNamespacePolicy};

pub use crate::proto::arp::{build_arp_reply, build_arp_request};
pub use crate::proto::icmp::{IcmpEchoRequestInput, build_icmp_echo_request};
pub use crate::proto::tcp::{
    TcpSegmentInput, TcpSegmentV6Input, build_tcp_segment, build_tcp_segment_v6,
};
pub use crate::proto::udp::{
    UdpDatagramInput, UdpDatagramV6Input, UdpStatusReplyInput, build_udp_datagram,
    build_udp_datagram_v6, build_udp_status_reply,
};

pub(crate) const DEFAULT_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 15]);
pub(crate) const DEFAULT_NETMASK: Ipv4Addr = Ipv4Addr([255, 255, 255, 0]);
pub(crate) const DEFAULT_GATEWAY_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 2]);
pub(crate) const DEFAULT_DNS_IP: Ipv4Addr = Ipv4Addr([10, 0, 2, 3]);

pub(crate) const UDP_ECHO_PORT: u16 = 10000;
pub(crate) const DHCP_CLIENT_PORT: u16 = 68;
pub(crate) const DHCP_SERVER_PORT: u16 = 67;
pub(crate) const DNS_DEFAULT_PORT: u16 = 53;
pub(crate) const DNS_CLIENT_PORT: u16 = 53000;
pub(crate) const DNS_CACHE_CAP: usize = 4;
pub(crate) const DNS_TTL_MIN: u32 = 5;
pub(crate) const DNS_TTL_MAX: u32 = 3600;
pub(crate) const DNS_MAX_CNAME_DEPTH: u8 = 4;
pub(crate) const TCP_DEFAULT_WINDOW: u16 = 4096;
