//! Origin-local UDP device for the browser. The native socket table owns the
//! bound ports, ephemeral allocation, bounded datagram queues and close/reuse.
use crate::net::socket::NetSockState;
pub struct DatagramService(NetSockState);
impl Default for DatagramService {
    fn default() -> Self {
        Self(NetSockState::new())
    }
}
impl DatagramService {
    pub fn bind(&mut self, port: u16) -> Result<u32, i32> {
        self.0.bind_udp4_exclusive(port)
    }
    pub fn port(&mut self, id: u32) -> Result<u16, i32> {
        self.0
            .slot_mut_by_sock_id(id)
            .map(|s| s.local_port)
            .ok_or(-(abi::errno::EBADF as i32))
    }
    pub fn close(&mut self, id: u32) -> Result<(), i32> {
        self.0.release_socket(id)
    }
    pub fn deliver(&mut self, id: u32, port: u16, payload: &[u8]) -> Result<u32, i32> {
        if payload.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
            return Err(-(abi::errno::EMSGSIZE as i32));
        }
        let from = self.port(id)?;
        Ok(self
            .0
            .ingest_udp4_with_sock_id(port, [127, 0, 0, 1], from, payload)
            .unwrap_or(0))
    }
    pub fn readable(&mut self, id: u32) -> Result<u32, i32> {
        self.0
            .slot_mut_by_sock_id(id)
            .map(|slot| u32::from(!slot.rxq.is_empty()))
            .ok_or(-(abi::errno::EBADF as i32))
    }
    pub fn receive(&mut self, id: u32, buf: &mut [u8]) -> Result<(usize, u16), i32> {
        let slot = self
            .0
            .slot_mut_by_sock_id(id)
            .ok_or(-(abi::errno::EBADF as i32))?;
        let packet = slot.rxq.pop_front().ok_or(-(abi::errno::EAGAIN as i32))?;
        let n = buf.len().min(usize::from(packet.len));
        buf[..n].copy_from_slice(&packet.payload[..n]);
        Ok((n, packet.src_port))
    }
}

mod requests {
    use crate::net::socket::NetSockState;
    use crate::net::{Ipv4Addr, Ipv6Addr, NamespaceRoute, NetNamespacePolicy};
    use abi::errno::{EAGAIN, ECONNREFUSED, EINVAL, ENOENT, EPERM};
    use abi::net::{
        NET_QUEUE_HEALTH_VERSION_V1, NetCfgV1, NetCfgV2, NetQueueHealthV1, NetSockOpcode,
    };
    use kagiroi_compat_rt::net_socket::NetSockRpcMsg;
    const NET_UNAVAILABLE_ERRNO: i32 = -(ECONNREFUSED as i32);
    // These two native observers only write hardware serial diagnostics.
    fn trace_dns_udp_payload_summary(_: &str, _: u16, _: u16, _: &[u8]) {}
    fn trace_dns_udp_query_summary(_: &str, _: u16, _: u16, _: &[u8]) {}
    include!("socket_request.rs");
    pub(super) fn dispatch(state: &mut NetSockState, req: &NetSockRpcMsg) -> NetSockRpcMsg {
        handle_req(state, req)
    }
}
impl DatagramService {
    pub fn process_user_ring(
        &mut self,
        slot: &mut kagiroi_compat_rt::net_socket::NetSockServerIpcV1Slot,
        pid: u32,
    ) -> Result<i32, libos_common::Error> {
        let Some((owner, ns)) = slot.request_owner_if_ready()? else {
            return Ok(0);
        };
        if owner != pid || ns != abi::net::WASM_USER_SOCKET_NAMESPACE_V1 {
            return Err(libos_common::Error::PermissionDenied);
        }
        if self.0.client_pid != owner || self.0.net_ns != ns {
            self.0.set_client_identity(owner, ns);
        }
        slot.ensure_req_doorbell_published()?;
        slot.try_load_resp_doorbell()?;
        if slot.response_lane_full_snapshot_v1()? {
            return Ok(0);
        }
        let mut req = kagiroi_compat_rt::net_socket::NetSockRpcMsg::default();
        match slot.try_recv_request_for_owner(&mut req, owner, ns) {
            Ok(()) => {}
            Err(libos_common::Error::NotFound | libos_common::Error::WouldBlock) => return Ok(0),
            Err(e) => return Err(e),
        }
        let response = requests::dispatch(&mut self.0, &req);
        slot.send_response_for_owner(&response, owner, ns)?;
        Ok(
            if req.opcode == abi::net::NetSockOpcode::Bind as u32 && response.errno == 0 {
                i32::from(req.local_port)
            } else if req.opcode == abi::net::NetSockOpcode::Recv as u32
                && response.errno == -(abi::errno::EAGAIN as i32)
            {
                response.errno
            } else {
                0
            },
        )
    }
}
