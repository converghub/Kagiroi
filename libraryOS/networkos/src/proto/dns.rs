use crate::net::address::{Ipv4Addr, Ipv6Addr};
use crate::net::{DEFAULT_DNS_IP, DNS_CACHE_CAP, DNS_DEFAULT_PORT};

pub const DNS_QTYPE_A: u16 = 1;
pub const DNS_QTYPE_AAAA: u16 = 28;

#[derive(Clone, Copy, Debug)]
pub(crate) enum DnsPhase {
    Idle,
    Querying,
    Done,
    Failed,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DnsCacheEntry {
    pub(crate) name_len: usize,
    pub(crate) name_buf: [u8; 256],
    pub(crate) record_type: u16,
    pub(crate) ip: Ipv4Addr,
    pub(crate) ip6: Ipv6Addr,
    pub(crate) ttl: u32,
    pub(crate) expiry_ticks: u64,
}

impl Default for DnsCacheEntry {
    fn default() -> Self {
        Self {
            name_len: 0,
            name_buf: [0; 256],
            record_type: 0,
            ip: Ipv4Addr([0; 4]),
            ip6: Ipv6Addr::UNSPECIFIED,
            ttl: 0,
            expiry_ticks: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DnsClient {
    pub(crate) phase: DnsPhase,
    pub(crate) txn_id: u16,
    pub(crate) retries: u8,
    pub(crate) next_retry_ticks: u64,
    pub(crate) name_len: usize,
    pub(crate) name_buf: [u8; 256],
    pub(crate) query_type: u16,
    pub(crate) result_ip: Ipv4Addr,
    pub(crate) result_ip6: Ipv6Addr,
    pub(crate) ttl: u32,
    pub(crate) server_ip: Ipv4Addr,
    pub(crate) server_ip6: Ipv6Addr,
    pub(crate) server_port: u16,
    pub(crate) server_is_v6: bool,
    pub(crate) server_index: u8,
    pub(crate) server_count: u8,
    pub(crate) cname_depth: u8,
    pub(crate) cache: [DnsCacheEntry; DNS_CACHE_CAP],
    pub(crate) cache_cursor: usize,
}

impl DnsClient {
    pub(crate) fn new() -> Self {
        Self {
            phase: DnsPhase::Idle,
            txn_id: 0,
            retries: 0,
            next_retry_ticks: 0,
            name_len: 0,
            name_buf: [0; 256],
            query_type: DNS_QTYPE_A,
            result_ip: Ipv4Addr([0; 4]),
            result_ip6: Ipv6Addr::UNSPECIFIED,
            ttl: 0,
            server_ip: DEFAULT_DNS_IP,
            server_ip6: Ipv6Addr::UNSPECIFIED,
            server_port: DNS_DEFAULT_PORT,
            server_is_v6: false,
            server_index: 0,
            server_count: 0,
            cname_depth: 0,
            cache: [DnsCacheEntry::default(); DNS_CACHE_CAP],
            cache_cursor: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DnsOverride {
    pub(crate) active: bool,
    pub(crate) ip: Ipv4Addr,
    pub(crate) port: u16,
}

impl DnsOverride {
    pub(crate) fn new() -> Self {
        Self {
            active: false,
            ip: Ipv4Addr([0; 4]),
            port: 0,
        }
    }
}
