//! Stage B4-1: the control requests NetworkOS answers on a network
//! connection (`crate::connection`), from the state the v1 slots answer
//! them from, under the namespace policy of the peer the Kernel stamped.
//! Stage B4-2b: a connection's datagrams leave by this NIC, and the ports
//! its own clients (v0, the v1 slots) and its own services hold are taken.
use super::VirtioNet;
use crate::connection::{Bulk, Kernel, Peer, Server, Uplink, answer_to, control_request, put};
use crate::net::socket::NetSockState;
use crate::net::{
    DHCP_CLIENT_PORT, DNS_CLIENT_PORT, Ipv4Addr, Ipv6Addr, NetNamespacePolicy, UDP_ECHO_PORT,
};
use abi::net::NetSockOpcode;
use kagiroi_compat_rt::net_socket::NetSockRpcMsg;

impl VirtioNet {
    /// The answer to `req` from a peer of `net_namespace`, or `None` when a
    /// network connection does not serve it yet.
    pub(crate) fn serve_connection(
        &self,
        net_namespace: u32,
        req: &NetSockRpcMsg,
    ) -> Option<NetSockRpcMsg> {
        if !control_request(req) {
            return None;
        }
        let policy = NetNamespacePolicy::new(net_namespace);
        let mut resp = answer_to(req);
        match NetSockOpcode::from_raw(req.opcode)? {
            NetSockOpcode::NetCfgGet if policy.allows_control_plane() => {
                put(&mut resp, &self.net_cfg)
            }
            NetSockOpcode::NetCfgGetV2 if policy.allows_control_plane() => {
                put(&mut resp, &self.net_cfg_v2())
            }
            NetSockOpcode::NetCfgGet | NetSockOpcode::NetCfgGetV2 => {
                resp.errno = -(abi::errno::EPERM as i32)
            }
            NetSockOpcode::DiagQueueHealth => put(&mut resp, &self.queue_health_snapshot()),
            _ => return None,
        }
        Some(resp)
    }
}

impl Uplink for VirtioNet {
    fn taken(&self, port: u16, ipv6: bool) -> bool {
        // NetworkOS's own DHCP and resolver ports and the UDP echo port are
        // taken before any socket sees a datagram to them.
        let own = !ipv6 && matches!(port, DHCP_CLIENT_PORT | UDP_ECHO_PORT);
        own || port == DNS_CLIENT_PORT
            || self.sock_state.datagram_receiver(port, ipv6).is_some()
            || self
                .sock_state_v1
                .iter()
                .any(|state| state.datagram_receiver(port, ipv6).is_some())
    }
    fn send4(&mut self, src_port: u16, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> i32 {
        match self.sock_send_udp(src_port, Ipv4Addr(dst_ip), dst_port, payload) {
            Ok(_receipt) => 0,
            Err(error) => super::socket::map_tx_publication_error(error),
        }
    }
    fn send6(&mut self, src_port: u16, dst_ip: [u8; 16], dst_port: u16, payload: &[u8]) -> i32 {
        match self.sock_send_udp6(src_port, Ipv6Addr(dst_ip), dst_port, payload) {
            Ok(_receipt) => 0,
            Err(error) => super::socket::map_tx_publication_error(error),
        }
    }
}

impl Server for VirtioNet {
    fn control(
        &mut self,
        _: &mut NetSockState,
        peer: Peer,
        req: &NetSockRpcMsg,
    ) -> Option<NetSockRpcMsg> {
        self.serve_connection(peer.net_namespace, req)
    }
    fn tcp(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        req: &NetSockRpcMsg,
        bulk: &mut Bulk<'_>,
        kernel: &mut dyn Kernel,
    ) -> Option<NetSockRpcMsg> {
        self.connection_tcp(id, namespace, requester, req, bulk, kernel)
    }
    fn ended(&mut self, id: u64, namespace: u32) {
        self.connection_tcp_ended(id, namespace);
    }
    fn release(&mut self, id: u64, namespace: u32, sock: u32) {
        self.connection_tcp_released(id, namespace, sock);
    }
    fn facts(&self, id: u64, namespace: u32, sock: u32) -> Option<abi::net::SocketFactsV1> {
        self.connection_facts(id, namespace, sock)
    }
    fn sockets(&self, id: u64, namespace: u32, each: &mut dyn FnMut(u32, u32, u64)) {
        self.connection_sockets(id, namespace, each);
    }
    fn detail(&self, id: u64, out: &mut alloc::string::String) {
        self.connection_detail(id, out);
    }
}
