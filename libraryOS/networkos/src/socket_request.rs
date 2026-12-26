// NetworkOS request dispatcher for both the native IPC-only service and its browser slot.
fn handle_req(state: &mut NetSockState, req: &NetSockRpcMsg) -> NetSockRpcMsg {
    let mut resp = NetSockRpcMsg {
        opcode: req.opcode,
        req_id: req.req_id,
        trace_id: req.trace_id,
        sock_id: req.sock_id,
        ..NetSockRpcMsg::default()
    };

    let Some(op) = NetSockOpcode::from_raw(req.opcode) else {
        resp.errno = -(EINVAL as i32);
        return resp;
    };

    match op {
        NetSockOpcode::TcpLocalBind
        | NetSockOpcode::TcpLocalListen
        | NetSockOpcode::TcpLocalAccept => resp.errno = -(abi::errno::EOPNOTSUPP as i32),
        NetSockOpcode::Bind => match state.alloc_socket(req.local_port) {
            Ok(sock_id) => {
                resp.sock_id = sock_id;
                resp.errno = 0;
            }
            Err(errno) => {
                resp.errno = errno;
            }
        },
        NetSockOpcode::Bind6 => match state.alloc_socket_v6(req.local_port) {
            Ok(sock_id) => {
                resp.sock_id = sock_id;
                resp.errno = 0;
            }
            Err(errno) => {
                resp.errno = errno;
            }
        },
        NetSockOpcode::Close => {
            resp.errno = match state.release_socket(req.sock_id) {
                Ok(()) => 0,
                Err(errno) => errno,
            };
        }
        NetSockOpcode::Send => match state.send_socket(req.sock_id, false) {
            Ok((sock_id, created)) => {
                resp.errno = handle_udp4_send(state, sock_id, req);
                let (bound, port) = state.finish_udp_send(sock_id, created, resp.errno);
                if created {
                    resp.sock_id = bound;
                    resp.local_port = port;
                }
            }
            Err(errno) => resp.errno = errno,
        },
        NetSockOpcode::Recv => {
            let Some(slot) = state.slot_mut_by_sock_id(req.sock_id) else {
                resp.errno = -(ENOENT as i32);
                return resp;
            };
            if let Some(dat) = slot.rxq.pop_front() {
                let data_len = usize::from(dat.len).min(resp.payload.len());
                resp.errno = 0;
                resp.src_ip = dat.src_ip;
                resp.src_port = dat.src_port;
                resp.payload_len = data_len as u16;
                resp.payload = dat.payload;
                trace_dns_udp_payload_summary(
                    "ipc-only-recv4",
                    dat.src_port,
                    slot.local_port,
                    &dat.payload[..data_len],
                );
            } else {
                resp.errno = -(EAGAIN as i32);
            }
        }
        NetSockOpcode::RecvAvailable => {
            let Some(slot) = state.slot_mut_by_sock_id(req.sock_id) else {
                resp.errno = -(ENOENT as i32);
                return resp;
            };
            if slot.ipv6 {
                resp.errno = -(EINVAL as i32);
                return resp;
            }
            resp.errno = 0;
            resp.local_port = slot.local_port;
            resp.payload_len = slot
                .rxq
                .front()
                .map(|dat| dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16))
                .unwrap_or(0);
        }
        NetSockOpcode::Send6 => {
            resp.errno = handle_udp6_send(state, req);
        }
        NetSockOpcode::Recv6 => {
            let Some(slot) = state.slot_mut_by_sock_id(req.sock_id) else {
                resp.errno = -(ENOENT as i32);
                return resp;
            };
            if let Some(dat) = slot.rxq.pop_front() {
                if !dat.is_v6 {
                    resp.errno = -(EAGAIN as i32);
                    return resp;
                }
                let data_len = usize::from(dat.len).min(resp.payload.len().saturating_sub(18));
                resp.errno = 0;
                resp.payload[..16].copy_from_slice(&dat.src_ip6);
                let port = dat.src_port.to_be_bytes();
                resp.payload[16] = port[0];
                resp.payload[17] = port[1];
                resp.payload[18..18 + data_len].copy_from_slice(&dat.payload[..data_len]);
                resp.payload_len = (18 + data_len) as u16;
                trace_dns_udp_payload_summary(
                    "ipc-only-recv6",
                    dat.src_port,
                    slot.local_port,
                    &dat.payload[..data_len],
                );
            } else {
                resp.errno = -(EAGAIN as i32);
            }
        }
        NetSockOpcode::NetCfgGet => {
            let cfg = NetCfgV1::default();
            let size = core::mem::size_of::<NetCfgV1>();
            if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &cfg as *const NetCfgV1 as *const u8,
                        resp.payload.as_mut_ptr(),
                        size,
                    );
                }
                resp.payload_len = size as u16;
                resp.errno = 0;
            } else {
                resp.errno = -(EINVAL as i32);
            }
        }
        NetSockOpcode::NetCfgGetV2 => {
            let cfg = NetCfgV2 {
                version: abi::net::NET_CFG_VERSION_V2,
                ..NetCfgV2::default()
            };
            let size = core::mem::size_of::<NetCfgV2>();
            if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &cfg as *const NetCfgV2 as *const u8,
                        resp.payload.as_mut_ptr(),
                        size,
                    );
                }
                resp.payload_len = size as u16;
                resp.errno = 0;
            } else {
                resp.errno = -(EINVAL as i32);
            }
        }
        NetSockOpcode::DiagQueueHealth => {
            let health = NetQueueHealthV1 {
                version: NET_QUEUE_HEALTH_VERSION_V1,
                ..NetQueueHealthV1::default()
            };
            let size = core::mem::size_of::<NetQueueHealthV1>();
            if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &health as *const NetQueueHealthV1 as *const u8,
                        resp.payload.as_mut_ptr(),
                        size,
                    );
                }
                resp.payload_len = size as u16;
                resp.errno = 0;
            } else {
                resp.errno = -(EINVAL as i32);
            }
        }
        NetSockOpcode::NetCfgSetDnsOverride
        | NetSockOpcode::DhcpStart
        | NetSockOpcode::DnsResolve
        | NetSockOpcode::DnsResolve6 => {
            resp.errno = NET_UNAVAILABLE_ERRNO;
        }
        NetSockOpcode::TcpOpen => {
            match NetNamespacePolicy::new(state.net_ns).route_ipv4(Ipv4Addr(req.dst_ip)) {
                NamespaceRoute::Deny => resp.errno = -(EPERM as i32),
                NamespaceRoute::Loopback => match state.tcp_loopback_alloc() {
                    Ok(sock_id) => {
                        resp.sock_id = sock_id;
                        resp.errno = 0;
                    }
                    Err(errno) => resp.errno = errno,
                },
                NamespaceRoute::External => resp.errno = NET_UNAVAILABLE_ERRNO,
            }
        }
        NetSockOpcode::TcpOpen6 => {
            let (dst_ip, _) = parse_v6_destination(req);
            match NetNamespacePolicy::new(state.net_ns).route_ipv6(Ipv6Addr(dst_ip)) {
                NamespaceRoute::Deny => resp.errno = -(EPERM as i32),
                NamespaceRoute::Loopback => match state.tcp_loopback_alloc() {
                    Ok(sock_id) => {
                        resp.sock_id = sock_id;
                        resp.errno = 0;
                    }
                    Err(errno) => resp.errno = errno,
                },
                NamespaceRoute::External => resp.errno = NET_UNAVAILABLE_ERRNO,
            }
        }
        NetSockOpcode::TcpSend => {
            let payload = req_payload(req);
            resp.errno = match state.tcp_loopback_send(req.sock_id, payload) {
                Ok(()) => 0,
                Err(errno) => errno,
            };
        }
        NetSockOpcode::TcpRecv
        | NetSockOpcode::TcpRecvWait
        | NetSockOpcode::TcpPeek
        | NetSockOpcode::TcpPeekWait => {
            let peek = matches!(op, NetSockOpcode::TcpPeek | NetSockOpcode::TcpPeekWait);
            let capacity = match req.payload_len {
                0 => resp.payload.len(),
                n => usize::from(n).min(resp.payload.len()),
            };
            match state.tcp_loopback_recv(req.sock_id, &mut resp.payload[..capacity], peek) {
                Ok(n) => {
                    resp.payload_len = n as u16;
                    resp.errno = 0;
                }
                Err(errno) => resp.errno = errno,
            }
        }
        NetSockOpcode::TcpShutdown => resp.errno = -(abi::errno::EOPNOTSUPP as i32),
        NetSockOpcode::TcpClose => match state.tcp_loopback_close(req.sock_id) {
            Ok(()) => resp.errno = 0,
            Err(errno) => resp.errno = errno,
        },
    }

    resp
}

fn req_payload(req: &NetSockRpcMsg) -> &[u8] {
    let len = usize::from(req.payload_len).min(req.payload.len());
    &req.payload[..len]
}

fn handle_udp4_send(state: &mut NetSockState, sock_id: u32, req: &NetSockRpcMsg) -> i32 {
    let local_port = match state.slot_mut_by_sock_id(sock_id) {
        Some(slot) if !slot.ipv6 => slot.local_port,
        Some(_) => return -(EINVAL as i32),
        None => return -(ENOENT as i32),
    };
    trace_dns_udp_query_summary("ipc-only-send4", local_port, req.dst_port, req_payload(req));
    match NetNamespacePolicy::new(state.net_ns).route_ipv4(Ipv4Addr(req.dst_ip)) {
        NamespaceRoute::Deny => -(EPERM as i32),
        NamespaceRoute::Loopback => {
            if state.ingest_udp4(req.dst_port, [127, 0, 0, 1], local_port, req_payload(req)) {
                0
            } else {
                -(ENOENT as i32)
            }
        }
        NamespaceRoute::External => NET_UNAVAILABLE_ERRNO,
    }
}

fn parse_v6_destination(req: &NetSockRpcMsg) -> ([u8; 16], u16) {
    let mut dst_ip = [0u8; 16];
    if req.payload_len as usize >= 16 {
        dst_ip.copy_from_slice(&req.payload[..16]);
    }
    let dst_port = if req.payload_len as usize >= 18 {
        u16::from_be_bytes([req.payload[16], req.payload[17]])
    } else {
        req.dst_port
    };
    (dst_ip, dst_port)
}

fn handle_udp6_send(state: &mut NetSockState, req: &NetSockRpcMsg) -> i32 {
    let local_port = match state.slot_mut_by_sock_id(req.sock_id) {
        Some(slot) if slot.ipv6 => slot.local_port,
        Some(_) => return -(EINVAL as i32),
        None => return -(ENOENT as i32),
    };
    let (dst_ip, dst_port) = parse_v6_destination(req);
    let payload_start = if req.payload_len as usize >= 18 {
        18
    } else {
        0
    };
    let payload = &req.payload[payload_start..usize::from(req.payload_len).min(req.payload.len())];
    trace_dns_udp_query_summary("ipc-only-send6", local_port, dst_port, payload);
    match NetNamespacePolicy::new(state.net_ns).route_ipv6(Ipv6Addr(dst_ip)) {
        NamespaceRoute::Deny => -(EPERM as i32),
        NamespaceRoute::Loopback => {
            let loopback = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
            if state.ingest_udp6(dst_port, loopback, local_port, payload) {
                0
            } else {
                -(ENOENT as i32)
            }
        }
        NamespaceRoute::External => NET_UNAVAILABLE_ERRNO,
    }
}
