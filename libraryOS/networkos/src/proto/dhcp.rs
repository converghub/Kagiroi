use crate::net::address::Ipv4Addr;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DhcpPhase {
    Idle,
    Discovering,
    Requesting,
    Bound,
    Renewing,
    Rebinding,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct DhcpOffer {
    pub(crate) ip: Ipv4Addr,
    pub(crate) server_id: Ipv4Addr,
    pub(crate) subnet: Ipv4Addr,
    pub(crate) router: Ipv4Addr,
    pub(crate) dns: [Ipv4Addr; abi::net::NET_CFG_DNS_MAX],
    pub(crate) dns_count: u8,
    pub(crate) lease_seconds: u32,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct DhcpClient {
    pub(crate) phase: DhcpPhase,
    pub(crate) xid: u32,
    pub(crate) retries: u8,
    pub(crate) next_retry_ticks: u64,
    pub(crate) offer: DhcpOffer,
    pub(crate) last_ticks: u64,
    pub(crate) t1_ticks: u64,
    pub(crate) t2_ticks: u64,
    pub(crate) lease_expiry_ticks: u64,
}

impl DhcpClient {
    pub(crate) fn new() -> Self {
        Self {
            phase: DhcpPhase::Idle,
            xid: 0,
            retries: 0,
            next_retry_ticks: 0,
            offer: DhcpOffer::default(),
            last_ticks: 0,
            t1_ticks: 0,
            t2_ticks: 0,
            lease_expiry_ticks: 0,
        }
    }
}
