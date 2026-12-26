//! IPv4 loopback for admitted Kernel connections. The same owner, issuance,
//! readiness and retirement rules apply with and without an external NIC.
use super::local_tcp::{Client as LocalClient, LocalTcp};
use super::{Ipv4Addr, NamespaceRoute, NetNamespacePolicy};
use crate::connection::{Bulk, Kernel, answer_to};
use kagiroi_compat_rt::net_socket::NetSockRpcMsg;

fn errno(e: isize) -> i32 {
    -(e as i32)
}

/// The local-stream client of connection `id` in net namespace `namespace`.
pub(crate) fn local_owner(id: u64, namespace: u32) -> LocalClient {
    LocalClient {
        // Never a v1 client's: those have a nonzero pid and no connection.
        pid: 0,
        namespace,
        connection: id,
    }
}

impl LocalTcp {
    pub(crate) fn serve_connection(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        req: &NetSockRpcMsg,
        bulk: &mut Bulk<'_>,
        kernel: &mut dyn Kernel,
    ) -> Option<NetSockRpcMsg> {
        let op = abi::net::NetSockOpcode::from_raw(req.opcode)?;
        self.connection_local_request(id, namespace, op, req)
            .then(|| self.connection_local(id, namespace, requester, op, req, bulk, kernel))
    }

    pub(crate) fn connection_sockets(
        &self,
        id: u64,
        namespace: u32,
        each: &mut dyn FnMut(u32, u32, u64),
    ) {
        let owner = local_owner(id, namespace);
        self.sockets_of(owner, |sock| {
            if let Some((levels, signature)) = self.levels(owner, sock) {
                each(sock, levels, signature);
            }
        });
    }

    /// Whether a request of connection `id` is for its loopback streams.
    fn connection_local_request(
        &self,
        id: u64,
        namespace: u32,
        op: abi::net::NetSockOpcode,
        req: &NetSockRpcMsg,
    ) -> bool {
        use abi::net::NetSockOpcode as Op;
        match op {
            Op::TcpLocalBind => req.sock_id == 0,
            Op::TcpLocalListen | Op::TcpLocalAccept => true,
            // A nonzero id polls an outstanding external open. Local opens
            // finish synchronously and can never allocate a second stream here.
            Op::TcpOpen => {
                req.sock_id == 0
                    && NetNamespacePolicy::new(namespace).route_ipv4(Ipv4Addr(req.dst_ip))
                        == NamespaceRoute::Loopback
            }
            Op::TcpOpen6 => false,
            _ => {
                abi::net::is_local_tcp_socket(req.sock_id)
                    && self.owns(local_owner(id, namespace), req.sock_id)
            }
        }
    }

    /// A loopback-stream request of connection `id` (stage B4-2d): each
    /// socket the answer names is issued to the Kernel first, a closed one
    /// is retired. A stream accepted on a listener `requester` adopted is
    /// that connection's (stage B4).
    #[allow(clippy::too_many_arguments)]
    fn connection_local(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        op: abi::net::NetSockOpcode,
        req: &NetSockRpcMsg,
        bulk: &mut Bulk<'_>,
        kernel: &mut dyn Kernel,
    ) -> NetSockRpcMsg {
        use abi::net::NetSockOpcode as Op;
        let owner = local_owner(id, namespace);
        let mut resp = answer_to(req);
        let result: core::result::Result<(), i32> = (|| {
            match op {
                Op::TcpLocalBind => {
                    if req.src_ip != [127, 0, 0, 1] {
                        return Err(errno(abi::errno::EOPNOTSUPP));
                    }
                    let (sock, port) = self.bind(owner, req.local_port)?;
                    let issued = kernel.issue(id, sock);
                    if issued != 0 {
                        let _ = self.close(owner, sock);
                        return Err(issued as i32);
                    }
                    (resp.sock_id, resp.local_port) = (sock, port);
                    resp.src_ip = req.src_ip;
                }
                Op::TcpLocalListen => {
                    self.listen(owner, req.sock_id, req.dst_port.into())?;
                }
                Op::TcpLocalAccept => {
                    let (sock, port, peer) = self.accept(owner, req.sock_id)?;
                    let taker = local_owner(requester, namespace);
                    if taker != owner {
                        self.give(owner, sock, taker)?;
                    }
                    let issued = kernel.issue(requester, sock);
                    if issued != 0 {
                        let _ = self.abort(taker, sock);
                        return Err(issued as i32);
                    }
                    (resp.sock_id, resp.local_port, resp.dst_port) = (sock, port, peer);
                    resp.src_ip = [127, 0, 0, 1];
                }
                Op::TcpOpen => {
                    let (sock, port, server, listener) = self.connect(owner, req.dst_port)?;
                    let issued = kernel.issue(id, sock);
                    if issued != 0 {
                        self.cancel_connect(owner, sock, server, listener);
                        return Err(issued as i32);
                    }
                    (resp.sock_id, resp.local_port) = (sock, port);
                    resp.src_ip = [127, 0, 0, 1];
                }
                Op::TcpSend => {
                    let len = usize::from(req.payload_len).min(req.payload.len());
                    let payload = if bulk.input.is_empty() {
                        &req.payload[..len]
                    } else {
                        bulk.input
                    };
                    let (n, _, _) = self.write(owner, req.sock_id, payload)?;
                    resp.payload_len = n.min(u16::MAX as usize) as u16;
                }
                Op::TcpRecv | Op::TcpRecvWait | Op::TcpPeek | Op::TcpPeekWait => {
                    let peek = matches!(op, Op::TcpPeek | Op::TcpPeekWait);
                    if bulk.room != 0 {
                        bulk.output.resize(bulk.room, 0);
                        let got = self.receive(owner, req.sock_id, &mut bulk.output[..], peek);
                        bulk.output.truncate(*got.as_ref().unwrap_or(&0));
                        got?;
                    } else {
                        let cap = match req.payload_len {
                            0 => resp.payload.len(),
                            n => usize::from(n).min(resp.payload.len()),
                        };
                        let n = self.receive(owner, req.sock_id, &mut resp.payload[..cap], peek)?;
                        resp.payload_len = n as u16;
                    }
                }
                Op::TcpShutdown => {
                    let (read, write) = match i32::from_le_bytes(req.dst_ip) {
                        0 => (true, false),
                        1 => (false, true),
                        2 => (true, true),
                        _ => return Err(errno(abi::errno::EINVAL)),
                    };
                    if write {
                        self.shutdown_write(owner, req.sock_id)?;
                    }
                    if read {
                        self.shutdown_read(owner, req.sock_id)?;
                    }
                }
                Op::TcpClose => {
                    self.close(owner, req.sock_id)?;
                    kernel.retire(id, req.sock_id);
                }
                _ => return Err(errno(abi::errno::EOPNOTSUPP)),
            }
            Ok(())
        })();
        if let Err(e) = result {
            resp.errno = e;
        }
        resp
    }
}
