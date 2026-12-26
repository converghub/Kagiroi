use super::*;

pub fn tcp_close_v1(sock_id: u32) -> Result<()> {
    ensure_client_ready_v1_or_pending_ioerror()?;
    let layout = layout_v1();
    let slot = CLIENT_V1_SLOT.load(Ordering::Acquire);
    let req_base = req_base_uva_v1(slot);
    let resp_base = resp_base_uva_v1(slot);

    let req_id = {
        let mut pending = match CLIENT_V1_PENDING.try_lock() {
            Some(guard) => guard,
            None => return Err(Error::WouldBlock),
        };
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpClose);
                let trace_id = req.trace_id;
                req.sock_id = sock_id;
                let req_id = super::init::push_client_request_v1(req_base, layout, &req)?;
                *pending = Some(ClientPending::TcpClose { req_id, sock_id });
                set_client_v1_pending_trace_id(trace_id);
                req_id
            }
            Some(ClientPending::TcpClose {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };
    let trace_id = client_v1_pending_trace_id();

    let mut resp = NetSockRpcMsg::default();
    if pop_matching_client_response_v1(
        resp_base,
        layout,
        req_id,
        trace_id,
        sock_id,
        "tcp_close_resp",
        &mut resp,
    )? {
        clear_client_v1_pending();
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn udp_bind(port: u16) -> Result<u32> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();

    // at most one in-flight request per client (v0)
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Bind);
                req.local_port = port;
                req.payload_len = 0;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Bind { req_id, port });
                req_id
            }
            Some(ClientPending::Bind { req_id, port: p }) if p == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn udp_bind_v6(port: u16) -> Result<u32> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Bind6);
                req.local_port = port;
                req.payload_len = 0;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Bind6 { req_id, port });
                req_id
            }
            Some(ClientPending::Bind6 { req_id, port: p }) if p == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn udp_send(sock_id: u32, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();

    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Send);
                req.sock_id = sock_id;
                req.dst_ip = dst_ip;
                req.dst_port = dst_port;
                let len = payload.len().min(NET_SOCK_MAX_PAYLOAD);
                req.payload_len = len as u16;
                req.payload[..len].copy_from_slice(&payload[..len]);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Send { req_id, sock_id });
                req_id
            }
            Some(ClientPending::Send {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn udp_send_v6(sock_id: u32, dst_ip: [u8; 16], dst_port: u16, payload: &[u8]) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Send6);
                req.sock_id = sock_id;
                let max_payload = NET_SOCK_MAX_PAYLOAD.saturating_sub(18);
                let len = payload.len().min(max_payload);
                req.payload_len = (len + 18) as u16;
                req.payload[..16].copy_from_slice(&dst_ip);
                let port = dst_port.to_be_bytes();
                req.payload[16] = port[0];
                req.payload[17] = port[1];
                req.payload[18..18 + len].copy_from_slice(&payload[..len]);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Send6 { req_id, sock_id });
                req_id
            }
            Some(ClientPending::Send6 {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn udp_recv(
    sock_id: u32,
    buf: &mut [u8],
    out_src_ip: &mut [u8; 4],
    out_src_port: &mut u16,
) -> Result<usize> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();

    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Recv);
                req.sock_id = sock_id;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Recv { req_id, sock_id });
                req_id
            }
            Some(ClientPending::Recv {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        let len = (resp.payload_len as usize).min(NET_SOCK_MAX_PAYLOAD);
        let out_len = len.min(buf.len());
        buf[..out_len].copy_from_slice(&resp.payload[..out_len]);
        *out_src_ip = resp.src_ip;
        *out_src_port = resp.src_port;
        return Ok(out_len);
    }
    Err(Error::WouldBlock)
}

pub fn udp_recv_v6(
    sock_id: u32,
    buf: &mut [u8],
    out_src_ip: &mut [u8; 16],
    out_src_port: &mut u16,
) -> Result<usize> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::Recv6);
                req.sock_id = sock_id;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::Recv6 { req_id, sock_id });
                req_id
            }
            Some(ClientPending::Recv6 {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        if resp.payload_len as usize >= 18 {
            out_src_ip.copy_from_slice(&resp.payload[..16]);
            *out_src_port = u16::from_be_bytes([resp.payload[16], resp.payload[17]]);
            let data_len = (resp.payload_len as usize).saturating_sub(18);
            let out_len = data_len.min(buf.len());
            buf[..out_len].copy_from_slice(&resp.payload[18..18 + out_len]);
            return Ok(out_len);
        }
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn net_cfg_get() -> Result<NetCfgV1> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::NetCfgGet);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::NetCfgGet { req_id });
                req_id
            }
            Some(ClientPending::NetCfgGet { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        let want = size_of::<NetCfgV1>();
        if resp.payload_len as usize >= want {
            let mut cfg = NetCfgV1::default();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    resp.payload.as_ptr(),
                    &mut cfg as *mut NetCfgV1 as *mut u8,
                    want,
                );
            }
            return Ok(cfg);
        }
        return Err(Error::IOError);
    }
    Err(Error::WouldBlock)
}

pub fn net_cfg_get_v2() -> Result<NetCfgV2> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::NetCfgGetV2);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::NetCfgGetV2 { req_id });
                req_id
            }
            Some(ClientPending::NetCfgGetV2 { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        let want = size_of::<NetCfgV2>();
        if resp.payload_len as usize >= want {
            let mut cfg = NetCfgV2::default();
            unsafe {
                core::ptr::copy_nonoverlapping(
                    resp.payload.as_ptr(),
                    &mut cfg as *mut NetCfgV2 as *mut u8,
                    want,
                );
            }
            return Ok(cfg);
        }
        Err(Error::IOError)
    } else {
        Err(Error::WouldBlock)
    }
}

pub fn net_cfg_set_dns_override(ip: [u8; 4], port: u16) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::NetCfgSetDnsOverride);
                let override_cfg = NetDnsOverrideV1 {
                    ip,
                    port,
                    reserved0: 0,
                };
                let len = size_of::<NetDnsOverrideV1>();
                if len > NET_SOCK_MAX_PAYLOAD {
                    return Err(Error::InvalidArgument);
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        &override_cfg as *const NetDnsOverrideV1 as *const u8,
                        req.payload.as_mut_ptr(),
                        len,
                    );
                }
                req.payload_len = len as u16;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::NetCfgSetDnsOverride { req_id, ip, port });
                req_id
            }
            Some(ClientPending::NetCfgSetDnsOverride {
                req_id,
                ip: p,
                port: prt,
            }) if p == ip && prt == port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dhcp_start() -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let req = NetSockRpcMsg::new(NetSockOpcode::DhcpStart);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::DhcpStart { req_id });
                req_id
            }
            Some(ClientPending::DhcpStart { req_id }) => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dns_resolve(name: &str, out_ip: &mut [u8; 4], out_ttl: &mut u32) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    if name.is_empty() || name.len() > NET_SOCK_MAX_PAYLOAD {
        return Err(Error::InvalidArgument);
    }
    let layout = layout();
    let name_hash = hash_name(name);
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::DnsResolve);
                let bytes = name.as_bytes();
                req.payload_len = bytes.len() as u16;
                req.payload[..bytes.len()].copy_from_slice(bytes);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::DnsResolve { req_id, name_hash });
                req_id
            }
            Some(ClientPending::DnsResolve {
                req_id,
                name_hash: h,
            }) if h == name_hash => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        *out_ip = resp.src_ip;
        if resp.payload_len as usize >= 4 {
            let ttl = u32::from_le_bytes([
                resp.payload[0],
                resp.payload[1],
                resp.payload[2],
                resp.payload[3],
            ]);
            *out_ttl = ttl;
        } else {
            *out_ttl = 0;
        }
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn dns_resolve_v6(name: &str, out_ip: &mut [u8; 16], out_ttl: &mut u32) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    if name.is_empty() || name.len() > NET_SOCK_MAX_PAYLOAD {
        return Err(Error::InvalidArgument);
    }
    let layout = layout();
    let name_hash = hash_name(name);
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::DnsResolve6);
                let bytes = name.as_bytes();
                req.payload_len = bytes.len() as u16;
                req.payload[..bytes.len()].copy_from_slice(bytes);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::DnsResolve6 { req_id, name_hash });
                req_id
            }
            Some(ClientPending::DnsResolve6 {
                req_id,
                name_hash: h,
            }) if h == name_hash => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        if resp.payload_len as usize >= 20 {
            out_ip.copy_from_slice(&resp.payload[..16]);
            let ttl = u32::from_le_bytes([
                resp.payload[16],
                resp.payload[17],
                resp.payload[18],
                resp.payload[19],
            ]);
            *out_ttl = ttl;
            return Ok(());
        }
        Err(Error::IOError)
    } else {
        Err(Error::WouldBlock)
    }
}

pub fn tcp_open(dst_ip: [u8; 4], dst_port: u16) -> Result<u32> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpOpen);
                req.dst_ip = dst_ip;
                req.dst_port = dst_port;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::TcpOpen {
                    req_id,
                    dst_ip,
                    dst_port,
                });
                req_id
            }
            Some(ClientPending::TcpOpen {
                req_id,
                dst_ip: ip,
                dst_port: port,
            }) if ip == dst_ip && port == dst_port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn tcp_open_v6(dst_ip: [u8; 16], dst_port: u16) -> Result<u32> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpOpen6);
                req.dst_port = dst_port;
                req.payload_len = 18;
                req.payload[..16].copy_from_slice(&dst_ip);
                let port = dst_port.to_be_bytes();
                req.payload[16] = port[0];
                req.payload[17] = port[1];
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::TcpOpen6 {
                    req_id,
                    dst_ip,
                    dst_port,
                });
                req_id
            }
            Some(ClientPending::TcpOpen6 {
                req_id,
                dst_ip: ip,
                dst_port: port,
            }) if ip == dst_ip && port == dst_port => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(resp.sock_id);
    }
    Err(Error::WouldBlock)
}

pub fn tcp_send(sock_id: u32, payload: &[u8]) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpSend);
                req.sock_id = sock_id;
                let len = payload.len().min(NET_SOCK_MAX_PAYLOAD);
                req.payload_len = len as u16;
                req.payload[..len].copy_from_slice(&payload[..len]);
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::TcpSend { req_id, sock_id });
                req_id
            }
            Some(ClientPending::TcpSend {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

pub fn tcp_recv(sock_id: u32, buf: &mut [u8]) -> Result<usize> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpRecv);
                req.sock_id = sock_id;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::TcpRecv { req_id, sock_id });
                req_id
            }
            Some(ClientPending::TcpRecv {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        let len = (resp.payload_len as usize).min(NET_SOCK_MAX_PAYLOAD);
        let out_len = len.min(buf.len());
        buf[..out_len].copy_from_slice(&resp.payload[..out_len]);
        return Ok(out_len);
    }
    Err(Error::WouldBlock)
}

pub fn tcp_close(sock_id: u32) -> Result<()> {
    ensure_client_ready_or_ioerror()?;
    let layout = layout();
    let req_id = {
        let mut pending = CLIENT_PENDING.lock();
        match *pending {
            None => {
                let mut req = NetSockRpcMsg::new(NetSockOpcode::TcpClose);
                req.sock_id = sock_id;
                let req_id = push_ring_msg(
                    request_base(),
                    layout,
                    &req,
                    &REQ_DOORBELL_CAP,
                    &REQ_DOORBELL_GOV,
                    &REQ_DOORBELL_LOG_COUNT,
                    "req",
                )?;
                *pending = Some(ClientPending::TcpClose { req_id, sock_id });
                req_id
            }
            Some(ClientPending::TcpClose {
                req_id,
                sock_id: sid,
            }) if sid == sock_id => req_id,
            Some(_) => return Err(Error::WouldBlock),
        }
    };

    let mut resp = NetSockRpcMsg::default();
    if pop_client_response_v0(response_base(), layout, &mut resp)? {
        if resp.req_id != req_id {
            clear_client_pending_on_req_mismatch();
            return Err(Error::IOError);
        }
        *CLIENT_PENDING.lock() = None;
        errno_to_error(resp.errno)?;
        return Ok(());
    }
    Err(Error::WouldBlock)
}

#[derive(Clone, Copy, Debug)]
pub struct NetSockRingSnapshot {
    pub head: u32,
    pub tail: u32,
    pub head_status: u32,
    pub head_opcode: u32,
    pub head_req_id: u64,
}

fn snapshot_ring(base_uva: usize, layout: RingLayout) -> Result<NetSockRingSnapshot> {
    let hdr = unsafe { &*(base_uva as *const NetSockRingHeader) };
    require_header_ready(hdr, layout)?;
    let capacity = hdr.entry_count.max(1);
    let head = hdr.head.load(Ordering::Acquire) % capacity;
    let tail = hdr.tail.load(Ordering::Acquire) % capacity;
    let slot = head as usize;
    let entry = unsafe {
        &*((base_uva + layout.entry_offset + slot * layout.entry_stride) as *const NetSockRpcEntry)
    };
    let head_status = entry.status.load(Ordering::Acquire);
    let head_opcode = entry.opcode;
    let head_req_id = entry.req_id;
    Ok(NetSockRingSnapshot {
        head,
        tail,
        head_status,
        head_opcode,
        head_req_id,
    })
}

/// Server-side IPC binding for NetworkOS (req consumer + resp producer).
pub struct NetSockServerIpc {
    layout: RingLayout,
}

impl NetSockServerIpc {
    pub fn new(boot_info: *const BootInfo) -> Result<Self> {
        let layout = layout();
        let caps = select_xchan_pages_from_bootinfo(boot_info)?;

        map_ring_pages(request_base(), &caps[0..2])?;
        map_ring_pages(response_base(), &caps[2..4])?;

        // producer init: resp ring (NetworkOS -> DisplayOS)
        init_producer_header(response_base(), layout);

        // consumer publish: req ring (DisplayOS -> NetworkOS) doorbell cap targeting NetworkOS.
        {
            let hdr = unsafe { &mut *req_header_ptr() };
            if hdr.reserved1.load(Ordering::Acquire) == 0 {
                let cfg = libos_common::kxps_generated::CH_DISPLAY_TO_NETWORK;
                let mut doorbell = Capability::default();
                libos_common::eventtx::event_create(
                    &mut doorbell,
                    cfg.doorbell_rate,
                    cfg.doorbell_burst,
                    NETWORKOS_PID,
                )?;
                exo_grant(DISPLAYOS_PID, &doorbell)?;
                publish_doorbell_cap_to_header(req_header_ptr(), &doorbell);
                if !SERVER_INIT_LOGGED.swap(true, Ordering::AcqRel) {
                    let res_id = cap_res_id(&doorbell);
                    serial_println!(
                        "[NET][sock] req doorbell published to pid={} res=0x{:08x}",
                        DISPLAYOS_PID,
                        res_id
                    );
                }
            }
        }

        Ok(Self { layout })
    }

    pub fn try_recv_request(&mut self, out: &mut NetSockRpcMsg) -> Result<()> {
        pop_ring_msg(request_base(), self.layout, out)
    }

    pub fn send_response(&mut self, msg: &NetSockRpcMsg) -> Result<u64> {
        push_ring_msg(
            response_base(),
            self.layout,
            msg,
            &RESP_DOORBELL_CAP,
            &RESP_DOORBELL_GOV,
            &RESP_DOORBELL_LOG_COUNT,
            "resp",
        )
    }

    pub fn try_load_resp_doorbell(&mut self) -> Result<Option<Capability>> {
        match try_load_doorbell_cap_from_header(
            resp_header_ptr() as *const _,
            &RESP_DOORBELL_CAP,
            "resp",
            &RESP_DOORBELL_LOG_COUNT,
        ) {
            Ok(cap) => Ok(Some(cap)),
            Err(Error::NotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn debug_req_snapshot(&self) -> Result<NetSockRingSnapshot> {
        snapshot_ring(request_base(), self.layout)
    }

    pub fn debug_resp_snapshot(&self) -> Result<NetSockRingSnapshot> {
        snapshot_ring(response_base(), self.layout)
    }
}

/// Server-side IPC binding for NetworkOS (req consumer + resp producer), v1 slot.
pub struct NetSockServerIpcV1Slot {
    layout: RingLayout,
    slot_index: usize,
    req_base: usize,
    resp_base: usize,
    // resp doorbell published by client; response push must fail closed without it.
    resp_doorbell_cache: Mutex<Option<Capability>>,
    resp_doorbell_gov: Mutex<DoorbellGovernor>,
    resp_doorbell_log_count: AtomicUsize,
    heartbeat_doorbell_cache: Mutex<Option<Capability>>,
    heartbeat_doorbell_log_count: AtomicUsize,
    // req doorbell publish failure memo (influence fail-closed for non-principal pids)
    req_doorbell_failed_pid: u32,
    // one-shot diagnostics to confirm cross-process header visibility
    req_header_ready_logged: bool,
    // keep resp header identity aligned with req header (client_pid/net_ns)
    resp_header_synced: bool,
    resp_owner_loaded: bool,
    resp_owner_pid: u32,
    resp_owner_net_ns: u32,
}

impl NetSockServerIpcV1Slot {
    #[cfg(test)]
    pub(crate) fn new_test(req_base: usize, resp_base: usize) -> Self {
        Self {
            layout: layout_v1(),
            slot_index: abi::net::NET_XCHAN_V1_SLOT_NETWORK,
            req_base,
            resp_base,
            resp_doorbell_cache: Mutex::new(None),
            resp_doorbell_gov: Mutex::new(DoorbellGovernor::new(
                libos_common::xchan::DoorbellGovernorConfig::conservative(),
            )),
            resp_doorbell_log_count: AtomicUsize::new(0),
            heartbeat_doorbell_cache: Mutex::new(None),
            heartbeat_doorbell_log_count: AtomicUsize::new(0),
            req_doorbell_failed_pid: 0,
            req_header_ready_logged: false,
            resp_header_synced: false,
            resp_owner_loaded: false,
            resp_owner_pid: 0,
            resp_owner_net_ns: 0,
        }
    }

    #[inline(always)]
    fn invalidate_req_header_for_peer_read(&self) {
        if self.req_base == 0 {
            return;
        }
        #[cfg(target_arch = "aarch64")]
        {
            // NetworkOS reads request headers that are written by Linux tasks in a different
            // address space. Invalidate the header line before readiness/owner checks so polling
            // does not miss a newly published app-slot request.
            super::maybe_cache_maint_v1_range(
                self.req_base,
                0,
                core::mem::size_of::<NetSockRingHeaderV1>(),
                abi::cache::CACHE_MAINT_INVALIDATE,
            );
            super::v1_dsb_sy();
        }
    }

    pub fn new(boot_info: *const BootInfo, slot_index: usize) -> Result<Self> {
        let layout = layout_v1();
        let slot = xchan_v1_slot_caps_from_bootinfo(boot_info, slot_index)?;
        let req_base = req_base_uva_v1(slot_index);
        let resp_base = resp_base_uva_v1(slot_index);

        let ring_perm = v1_ring_perm();
        if let Err(err) = map_ring_pages_with_perm(req_base, &slot[0..2], ring_perm) {
            use core::sync::atomic::{AtomicBool, Ordering};
            static REQ_MAP_LOGGED: AtomicBool = AtomicBool::new(false);
            if !REQ_MAP_LOGGED.swap(true, Ordering::Relaxed) {
                let res0 =
                    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[0].res_id)) };
                let rights0 =
                    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[0].rights)) };
                let mac0 = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[0].mac)) };
                serial_println!(
                    "[NET][sock] v1 map req failed slot={} err={:?} res0=0x{:08x} rights0=0x{:08x} mac0=0x{:016x}",
                    slot_index,
                    err,
                    res0,
                    rights0,
                    mac0
                );
            }
            return Err(err);
        }
        if let Err(err) = map_ring_pages_with_perm(resp_base, &slot[2..4], ring_perm) {
            use core::sync::atomic::{AtomicBool, Ordering};
            static RESP_MAP_LOGGED: AtomicBool = AtomicBool::new(false);
            if !RESP_MAP_LOGGED.swap(true, Ordering::Relaxed) {
                let res2 =
                    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[2].res_id)) };
                let rights2 =
                    unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[2].rights)) };
                let mac2 = unsafe { core::ptr::read_unaligned(core::ptr::addr_of!(slot[2].mac)) };
                serial_println!(
                    "[NET][sock] v1 map resp failed slot={} err={:?} res2=0x{:08x} rights2=0x{:08x} mac2=0x{:016x}",
                    slot_index,
                    err,
                    res2,
                    rights2,
                    mac2
                );
            }
            return Err(err);
        }
        super::register_v1_slot_caps(slot_index, &slot);

        // producer init: resp ring (NetworkOS -> client)
        init_producer_header_v1(resp_base, layout, 0, 0);
        // The bootstrap wake for native clients that have no request doorbell
        // yet. Without it only the Linux adapter, which signals NetworkOS
        // itself, can reach this slot; the Root then refuses native admission.
        match super::admission::network_admission_doorbell_v1() {
            Ok(cap) => {
                super::admission::publish_admission_doorbell_v1(resp_base, &cap);
                // Wake the Root: it delegates the doorbell to clients it
                // created before this publication.
                match super::admission::notify_root_v1(boot_info) {
                    Ok(true) => {}
                    Ok(false) => serial_println!(
                        "[NET][sock] v1 admission root notify absent slot={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                        slot_index
                    ),
                    Err(err) => serial_println!(
                        "[NET][sock] v1 admission root notify err slot={} err={:?} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                        slot_index,
                        err
                    ),
                }
            }
            Err(err) => serial_println!(
                "[NET][sock] v1 admission doorbell unavailable slot={} err={:?} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                slot_index,
                err
            ),
        }
        {
            use core::sync::atomic::AtomicBool;
            static RESP_HDR_LOGGED: AtomicBool = AtomicBool::new(false);
            if NET_SOCK_DEBUG_TRACE && !RESP_HDR_LOGGED.swap(true, Ordering::Relaxed) {
                let hdr = unsafe { &*resp_header_ptr_v1(resp_base) };
                let latch = v1_u32_load(&hdr.reserved0, Ordering::Acquire);
                serial_println!(
                    "[NET][sock][dbg] v1 resp header init slot={} latch={} magic=0x{:x} ver={} count={} stride={}",
                    slot_index,
                    latch,
                    hdr.magic,
                    hdr.version,
                    hdr.entry_count,
                    hdr.entry_stride
                );
            }
        }
        Ok(Self {
            layout,
            slot_index,
            req_base,
            resp_base,
            resp_doorbell_cache: Mutex::new(None),
            resp_doorbell_gov: Mutex::new(DoorbellGovernor::new(
                libos_common::kxps_generated::CH_NETWORK_TO_DISPLAY.doorbell_governor,
            )),
            resp_doorbell_log_count: AtomicUsize::new(0),
            heartbeat_doorbell_cache: Mutex::new(None),
            heartbeat_doorbell_log_count: AtomicUsize::new(0),
            req_doorbell_failed_pid: 0,
            req_header_ready_logged: false,
            resp_header_synced: false,
            resp_owner_loaded: false,
            resp_owner_pid: 0,
            resp_owner_net_ns: 0,
        })
    }

    pub fn slot_index(&self) -> usize {
        self.slot_index
    }

    pub fn ensure_req_doorbell_published(&mut self) -> Result<()> {
        self.invalidate_req_header_for_peer_read();
        let hdr = unsafe { &mut *req_header_ptr_v1(self.req_base) };
        match classify_header_readiness_v1(hdr, self.layout) {
            HeaderReadinessV1::Ready => {}
            HeaderReadinessV1::Blank => return Ok(()),
            HeaderReadinessV1::Corrupt => return Err(Error::IOError),
        }
        let client_pid = v1_u32_load(&hdr.client_pid, Ordering::Acquire);
        let client_net_ns = v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire);
        self.sync_resp_header_identity(client_pid, client_net_ns)?;
        if !self.req_header_ready_logged {
            self.req_header_ready_logged = true;
            serial_println!(
                "[NET][sock] v1 req header ready slot={} client_pid={} head={} tail={} doorbell_ready={}",
                self.slot_index,
                client_pid,
                v1_u32_load(&hdr.head, Ordering::Acquire),
                v1_u32_load(&hdr.tail, Ordering::Acquire),
                v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire)
            );
        }
        if v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire) != 0 {
            return Ok(());
        }
        if client_pid == 0 {
            return Err(Error::InvalidArgument);
        }
        if self.req_doorbell_failed_pid == client_pid {
            return Err(Error::PermissionDenied);
        }

        let cfg = libos_common::kxps_generated::CH_DISPLAY_TO_NETWORK;
        let mut doorbell = Capability::default();
        libos_common::eventtx::event_create(
            &mut doorbell,
            cfg.doorbell_rate,
            cfg.doorbell_burst,
            NETWORKOS_PID,
        )?;
        match grant_v1_notification_to(client_pid, &doorbell) {
            Ok(()) => {
                publish_doorbell_cap_to_header_v1(req_header_ptr_v1(self.req_base), &doorbell);
                let res_id = cap_res_id(&doorbell);
                serial_println!(
                    "[NET][sock] req doorbell(v1) published slot={} pid={} res=0x{:08x}",
                    self.slot_index,
                    client_pid,
                    res_id
                );
            }
            Err(Error::PermissionDenied) => {
                self.req_doorbell_failed_pid = client_pid;
                return Err(Error::PermissionDenied);
            }
            Err(err) => return Err(err),
        }
        Ok(())
    }

    fn sync_resp_header_identity(&mut self, client_pid: u32, client_net_ns: u32) -> Result<()> {
        if client_pid == 0 {
            return Ok(());
        }
        let hdr = unsafe { &*resp_header_ptr_v1(self.resp_base) };
        #[cfg(target_arch = "aarch64")]
        {
            // Invalidate header first to avoid clobbering a newer tail value in the same cache line.
            super::maybe_cache_maint_v1_range(
                self.resp_base,
                0,
                core::mem::size_of::<abi::net::NetSockRingHeaderV1>(),
                abi::cache::CACHE_MAINT_INVALIDATE,
            );
        }
        require_header_ready_v1(hdr, self.layout)?;
        let prev_pid = v1_u32_load(&hdr.client_pid, Ordering::Acquire);
        let prev_ns = v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire);
        if prev_pid == client_pid && prev_ns == client_net_ns {
            return Ok(());
        }
        v1_u32_store(&hdr.client_pid, client_pid, Ordering::Release);
        v1_u32_store(&hdr.client_net_namespace, client_net_ns, Ordering::Release);
        #[cfg(target_arch = "aarch64")]
        {
            // Flush header after updating identity so peers observe updated client metadata without
            // regressing tail/head visibility.
            super::maybe_cache_maint_v1_range(
                self.resp_base,
                0,
                core::mem::size_of::<abi::net::NetSockRingHeaderV1>(),
                abi::cache::CACHE_MAINT_FLUSH_INVALIDATE,
            );
        }
        if !self.resp_header_synced {
            self.resp_header_synced = true;
            serial_println!(
                "[NET][sock] v1 resp header sync slot={} client_pid={} net_ns={}",
                self.slot_index,
                client_pid,
                client_net_ns
            );
        }
        Ok(())
    }

    pub fn try_recv_request_for_owner(
        &mut self,
        out: &mut NetSockRpcMsg,
        expected_pid: u32,
        expected_net_ns: u32,
    ) -> Result<()> {
        // Bind admission to the backend state that will execute this request.
        // A newer header must not rebind the notification cache and make a
        // new owner's request run under the previous owner's namespace/state.
        if !self.request_owner_matches(expected_pid, expected_net_ns)?
            || !self.response_owner_matches(expected_pid, expected_net_ns)?
        {
            return Err(Error::NotFound);
        }
        self.try_load_resp_doorbell()?;
        if self.loaded_response_owner_snapshot() != Some((expected_pid, expected_net_ns))
            || !self.request_owner_matches(expected_pid, expected_net_ns)?
        {
            return Err(Error::NotFound);
        }
        pop_ring_msg_v1(self.req_base, self.layout, out)?;
        if !self.request_owner_matches(expected_pid, expected_net_ns)?
            || !self.response_owner_matches(expected_pid, expected_net_ns)?
        {
            // A handoff racing consumption is not a successful request. Stop
            // the lane before the caller can execute it under stale state.
            self.fail_close_response_lane();
            return Err(Error::IOError);
        }
        Ok(())
    }

    pub fn peek_request_v1(&self, out: &mut NetSockRpcMsg) -> Result<()> {
        peek_ring_msg_v1(self.req_base, self.layout, out)
    }

    pub fn send_response(&mut self, msg: &NetSockRpcMsg) -> Result<u64> {
        let expected_owner = if self.resp_owner_loaded {
            Some((self.resp_owner_pid, self.resp_owner_net_ns))
        } else {
            None
        };
        if expected_owner.is_some() {
            match self.response_owner_matches_loaded()? {
                true => {}
                false => return Err(Error::NotFound),
            }
        }
        self.try_load_resp_doorbell()?;
        self.resp_doorbell_gov.lock().arm_signal_next_write();
        push_ring_msg_v1_for_owner(PushRingMsgV1ForOwnerInput {
            base_uva: self.resp_base,
            layout: self.layout,
            msg,
            doorbell_cache: &self.resp_doorbell_cache,
            doorbell_gov: &self.resp_doorbell_gov,
            log_count: &self.resp_doorbell_log_count,
            log_prefix: "resp",
            expected_owner,
            owner_header_ptr: self.req_header_ptr(),
        })
    }

    pub fn response_lane_full_snapshot_v1(&self) -> Result<bool> {
        let hdr = unsafe { &*(self.resp_base as *const NetSockRingHeaderV1) };
        require_header_ready_v1(hdr, self.layout)?;
        let capacity = hdr.entry_count.max(1);
        let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
        let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
        Ok((tail + 1) % capacity == head)
    }

    pub fn publish_tcp_writable(&mut self, sock_id: u32, writable: bool) -> Result<bool> {
        self.publish_tcp_level(
            self.resp_base,
            abi::net::NET_SOCK_V1_TX_STATE_OFFSET,
            sock_id,
            !writable,
        )
    }

    pub fn publish_tcp_readable(&mut self, sock_id: u32, readable: bool) -> Result<bool> {
        self.publish_tcp_level(
            self.req_base,
            abi::net::NET_SOCK_V1_REQUEST_TCP_READABLE_OFFSET,
            sock_id,
            readable,
        )
    }

    fn publish_tcp_level(
        &self,
        base: usize,
        offset: usize,
        sock_id: u32,
        set: bool,
    ) -> Result<bool> {
        let hdr = unsafe { &*resp_header_ptr_v1(base) };
        require_header_ready_v1(hdr, self.layout)?;
        let bit = abi::net::net_sock_external_tcp_bit(sock_id).ok_or(Error::InvalidArgument)?;
        let word = unsafe { &*((base + offset) as *const core::sync::atomic::AtomicU32) };
        let old = v1_u32_load(word, Ordering::Acquire);
        let state = if set { old | bit } else { old & !bit };
        if old == state {
            return Ok(false);
        }
        v1_u32_store(word, state, Ordering::Release);
        #[cfg(target_arch = "aarch64")]
        {
            super::maybe_cache_maint_v1_range(
                base,
                offset,
                4,
                abi::cache::CACHE_MAINT_FLUSH_INVALIDATE,
            );
            super::v1_dsb_sy();
        }
        Ok(true)
    }

    pub fn publish_rx_ready_sock_id(&mut self, sock_id: u32) -> Result<u32> {
        let hdr = unsafe { &*resp_header_ptr_v1(self.resp_base) };
        require_header_ready_v1(hdr, self.layout)?;
        let value = if sock_id == 0 {
            abi::net::NET_SOCK_V1_RX_READY_NONE
        } else {
            sock_id
        };
        v1_u32_store(&hdr.rx_ready_sock_id, value, Ordering::Release);
        #[cfg(target_arch = "aarch64")]
        {
            // This hint is consumed by the Linux compatibility poll path in another address space.
            // Publish the readiness hint before the peer consumes its notification.
            super::maybe_cache_maint_v1_range(
                self.resp_base,
                0,
                core::mem::size_of::<NetSockRingHeaderV1>(),
                abi::cache::CACHE_MAINT_FLUSH_INVALIDATE,
            );
            super::v1_dsb_sy();
        }
        Ok(value)
    }

    pub fn response_owner_matches(&self, expected_pid: u32, expected_net_ns: u32) -> Result<bool> {
        let (current_pid, current_net_ns) = self.current_response_owner()?;
        Ok(current_pid == expected_pid && current_net_ns == expected_net_ns)
    }

    pub fn response_owner_matches_loaded(&self) -> Result<bool> {
        if !self.resp_owner_loaded {
            return Ok(true);
        }
        Ok(
            self.response_owner_matches(self.resp_owner_pid, self.resp_owner_net_ns)?
                && self.request_owner_matches(self.resp_owner_pid, self.resp_owner_net_ns)?,
        )
    }

    pub fn loaded_response_owner_snapshot(&self) -> Option<(u32, u32)> {
        self.resp_owner_loaded
            .then_some((self.resp_owner_pid, self.resp_owner_net_ns))
    }

    pub fn send_response_for_owner(
        &mut self,
        msg: &NetSockRpcMsg,
        expected_pid: u32,
        expected_net_ns: u32,
    ) -> Result<u64> {
        if !self.response_owner_matches(expected_pid, expected_net_ns)?
            || !self.request_owner_matches(expected_pid, expected_net_ns)?
        {
            return Err(Error::NotFound);
        }
        self.try_load_resp_doorbell()?;
        // A new waiter may subscribe while an older response is still queued.
        // EventTx owns rate limiting/coalescing; every publication must reach
        // it, including nonempty -> nonempty, so that waiter receives a wake.
        self.resp_doorbell_gov.lock().arm_signal_next_write();
        push_ring_msg_v1_for_owner(PushRingMsgV1ForOwnerInput {
            base_uva: self.resp_base,
            layout: self.layout,
            msg,
            doorbell_cache: &self.resp_doorbell_cache,
            doorbell_gov: &self.resp_doorbell_gov,
            log_count: &self.resp_doorbell_log_count,
            log_prefix: "resp",
            expected_owner: Some((expected_pid, expected_net_ns)),
            owner_header_ptr: self.req_header_ptr(),
        })
    }

    pub fn fail_close_response_lane(&mut self) {
        let hdr = unsafe { &mut *resp_header_ptr_v1(self.resp_base) };
        let capacity = hdr.entry_count.max(1);
        let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
        let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
        poison_ring_header_v1(self.resp_base, hdr, head as usize, head, tail);
        *self.resp_doorbell_cache.lock() = None;
        *self.heartbeat_doorbell_cache.lock() = None;
        self.resp_owner_loaded = false;
        self.resp_owner_pid = 0;
        self.resp_owner_net_ns = 0;
    }

    pub fn try_load_resp_doorbell(&mut self) -> Result<Capability> {
        #[cfg(test)]
        let owner = self.current_response_owner()?.0;
        self.try_load_resp_doorbell_with_observer(|cap| {
            #[cfg(test)]
            {
                super::init::query_doorbell_signals_total(libos_common::eventtx::event_id_of(cap))?;
                Ok((owner, owner))
            }
            #[cfg(not(test))]
            {
                let observed = libos_common::eventtx::event_observe(cap)?;
                Ok((observed.stats.owner_pid, observed.stats.target_pid))
            }
        })
    }

    fn try_load_resp_doorbell_with_observer(
        &mut self,
        observe: impl FnOnce(&Capability) -> Result<(u32, u32)>,
    ) -> Result<Capability> {
        let cap = try_load_doorbell_cap_from_header_v1(
            resp_header_ptr_v1(self.resp_base) as *const _,
            &self.resp_doorbell_cache,
            Some(&self.resp_doorbell_gov),
            "resp",
            &self.resp_doorbell_log_count,
        )?;
        let (resp_pid, resp_net_ns) = self.current_response_owner()?;
        if self.req_base != 0 {
            let (req_pid, req_net_ns) = self.current_request_owner()?;
            if req_pid != resp_pid || req_net_ns != resp_net_ns {
                self.invalidate_resp_doorbell_cache();
                return Err(Error::NotFound);
            }
        }
        match observe(&cap) {
            Ok((owner, target)) if resp_pid != 0 && owner == resp_pid && target == resp_pid => {}
            Ok(_) => {
                self.invalidate_resp_doorbell_cache();
                return Err(Error::IOError);
            }
            Err(err) => {
                self.invalidate_resp_doorbell_cache();
                return Err(err);
            }
        }
        self.resp_owner_pid = resp_pid;
        self.resp_owner_net_ns = resp_net_ns;
        self.resp_owner_loaded = true;
        Ok(cap)
    }

    pub fn try_load_heartbeat_doorbell(&mut self) -> Result<Capability> {
        let cap = try_load_heartbeat_doorbell_cap_from_header_v1(
            resp_header_ptr_v1(self.resp_base) as *const _,
            &self.heartbeat_doorbell_cache,
            "resp",
            &self.heartbeat_doorbell_log_count,
        )?;
        let (resp_pid, resp_net_ns) = self.current_response_owner()?;
        if self.req_base != 0 {
            let (req_pid, req_net_ns) = self.current_request_owner()?;
            if req_pid != resp_pid || req_net_ns != resp_net_ns {
                self.invalidate_heartbeat_doorbell_cache();
                return Err(Error::NotFound);
            }
        }
        Ok(cap)
    }

    pub fn invalidate_heartbeat_doorbell_cache(&mut self) {
        *self.heartbeat_doorbell_cache.lock() = None;
    }

    pub fn invalidate_resp_doorbell_cache(&mut self) {
        *self.resp_doorbell_cache.lock() = None;
        self.resp_owner_loaded = false;
        self.resp_owner_pid = 0;
        self.resp_owner_net_ns = 0;
    }

    pub fn reset_response_ring_for_client_handoff(&mut self, client_pid: u32, client_net_ns: u32) {
        if self.response_owner_matches(client_pid, client_net_ns) == Ok(true) {
            // The new client may already have published its notification before
            // the backend notices the request-owner change. Do not erase it.
            self.invalidate_resp_doorbell_cache();
            self.invalidate_heartbeat_doorbell_cache();
            return;
        }
        reset_producer_ring_v1_clear_doorbells(
            self.resp_base,
            self.layout,
            client_pid,
            client_net_ns,
        );
        self.invalidate_resp_doorbell_cache();
        self.invalidate_heartbeat_doorbell_cache();
        self.resp_header_synced = false;
    }

    fn req_header_ptr(&self) -> Option<*const NetSockRingHeaderV1> {
        (self.req_base != 0).then(|| req_header_ptr_v1(self.req_base) as *const _)
    }

    fn request_owner_matches(&self, expected_pid: u32, expected_net_ns: u32) -> Result<bool> {
        if self.req_base == 0 {
            return Ok(true);
        }
        let (pid, net_ns) = self.current_request_owner()?;
        Ok(pid == expected_pid && net_ns == expected_net_ns)
    }

    pub fn request_owner_if_ready(&self) -> Result<Option<(u32, u32)>> {
        let Some(req_header_ptr) = self.req_header_ptr() else {
            return Ok(None);
        };
        self.invalidate_req_header_for_peer_read();
        let hdr = unsafe { &*req_header_ptr };
        match classify_header_readiness_v1(hdr, self.layout) {
            HeaderReadinessV1::Ready => Ok(Some((
                v1_u32_load(&hdr.client_pid, Ordering::Acquire),
                v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire),
            ))),
            HeaderReadinessV1::Blank => Ok(None),
            HeaderReadinessV1::Corrupt => Err(Error::IOError),
        }
    }

    pub fn request_owner_snapshot(&self) -> Result<(u32, u32)> {
        self.current_request_owner()
    }

    fn current_response_owner(&self) -> Result<(u32, u32)> {
        let hdr = unsafe { &*resp_header_ptr_v1(self.resp_base) };
        require_header_ready_v1(hdr, self.layout)?;
        Ok((
            v1_u32_load(&hdr.client_pid, Ordering::Acquire),
            v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire),
        ))
    }

    fn current_request_owner(&self) -> Result<(u32, u32)> {
        let Some(req_header_ptr) = self.req_header_ptr() else {
            return Err(Error::NotFound);
        };
        self.invalidate_req_header_for_peer_read();
        let hdr = unsafe { &*req_header_ptr };
        require_header_ready_v1(hdr, self.layout)?;
        Ok((
            v1_u32_load(&hdr.client_pid, Ordering::Acquire),
            v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire),
        ))
    }

    pub fn debug_req_snapshot_v1(&self) -> Result<NetSockRingSnapshotV1> {
        self.invalidate_req_header_for_peer_read();
        let hdr = unsafe { &*(self.req_base as *const NetSockRingHeaderV1) };
        if !is_header_ready_v1(hdr, self.layout) {
            return Err(Error::NotFound);
        }
        let capacity = hdr.entry_count.max(1);
        let head = v1_u32_load(&hdr.head, Ordering::Acquire) % capacity;
        let tail = v1_u32_load(&hdr.tail, Ordering::Acquire) % capacity;
        let next_tail = (tail + 1) % capacity;
        let head_entry = unsafe { &*ring_entry_ptr_v1(self.req_base, head as usize, self.layout) };
        let tail_entry = unsafe { &*ring_entry_ptr_v1(self.req_base, tail as usize, self.layout) };
        Ok(NetSockRingSnapshotV1 {
            slot: self.slot_index,
            client_pid: v1_u32_load(&hdr.client_pid, Ordering::Acquire),
            head,
            tail,
            capacity,
            next_tail_eq_head: next_tail == head,
            head_status: v1_u32_load(&head_entry.status, Ordering::Acquire),
            head_opcode: head_entry.opcode,
            head_req_id: head_entry.req_id,
            head_trace_id: head_entry.trace_id(),
            tail_status: v1_u32_load(&tail_entry.status, Ordering::Acquire),
            pending_kind: 0,
            pending_req_id: 0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libos_common::xchan::DoorbellGovernorConfig;
    use std::alloc::{Layout, alloc_zeroed, dealloc};

    static RING_API_TEST_LOCK: spin::Mutex<()> = spin::Mutex::new(());

    struct AlignedBuf {
        ptr: *mut u8,
        layout: Layout,
    }

    impl AlignedBuf {
        fn new(size: usize, align: usize) -> Self {
            let layout = Layout::from_size_align(size, align).expect("layout");
            let ptr = unsafe { alloc_zeroed(layout) };
            assert!(!ptr.is_null(), "alloc failed");
            Self { ptr, layout }
        }

        fn as_usize(&self) -> usize {
            self.ptr as usize
        }
    }

    impl Drop for AlignedBuf {
        fn drop(&mut self) {
            unsafe {
                dealloc(self.ptr, self.layout);
            }
        }
    }

    fn alloc_ring_buf() -> AlignedBuf {
        let size = NET_XCHAN_PAGES_PER_RING * PAGE_SIZE;
        AlignedBuf::new(size, 4096)
    }

    #[test]
    fn draining_one_tcp_socket_preserves_other_levels_across_datagram_notifications() {
        let request = alloc_ring_buf();
        let response = alloc_ring_buf();
        let base = response.as_usize();
        init_producer_header_v1(base, layout_v1(), 4103, 0);
        init_producer_header_v1(request.as_usize(), layout_v1(), 4103, 0);
        let mut slot = NetSockServerIpcV1Slot::new_test(request.as_usize(), base);
        let readable = unsafe {
            &*((request.as_usize() + abi::net::NET_SOCK_V1_REQUEST_TCP_READABLE_OFFSET)
                as *const core::sync::atomic::AtomicU32)
        };
        for (first, second) in [(1, 32), (32, 1)] {
            assert_eq!(slot.publish_tcp_readable(first, true), Ok(true));
            assert_eq!(slot.publish_tcp_readable(second, true), Ok(true));
            assert_eq!(slot.publish_rx_ready_sock_id(3), Ok(3));
            assert_eq!(slot.publish_tcp_readable(first, false), Ok(true));
            assert_eq!(slot.publish_tcp_readable(first, false), Ok(false));
            let remaining = abi::net::net_sock_external_tcp_bit(second).unwrap();
            assert_eq!(v1_u32_load(readable, Ordering::Acquire), remaining);
            assert_eq!(slot.publish_tcp_readable(second, false), Ok(true));
        }
        assert_eq!(
            slot.publish_tcp_readable(33, true),
            Err(Error::InvalidArgument)
        );
        assert_eq!(v1_u32_load(readable, Ordering::Acquire), 0);
    }

    #[test]
    fn acknowledged_tcp_socket_reopens_just_its_own_write_window() {
        let request = alloc_ring_buf();
        let response = alloc_ring_buf();
        let base = response.as_usize();
        init_producer_header_v1(base, layout_v1(), 4103, 0);
        let mut slot = NetSockServerIpcV1Slot::new_test(request.as_usize(), base);
        let word = unsafe {
            &*((base + abi::net::NET_SOCK_V1_TX_STATE_OFFSET)
                as *const core::sync::atomic::AtomicU32)
        };
        assert_eq!(slot.publish_tcp_writable(1, false), Ok(true));
        assert_eq!(slot.publish_tcp_writable(2, false), Ok(true));
        assert_eq!(slot.publish_tcp_writable(1, false), Ok(false));
        assert_eq!(v1_u32_load(word, Ordering::Acquire), 3);
        assert_eq!(slot.publish_tcp_writable(1, true), Ok(true));
        assert_eq!(v1_u32_load(word, Ordering::Acquire), 2);
        assert_eq!(
            slot.publish_tcp_writable(99, true),
            Err(Error::InvalidArgument)
        );
        assert_eq!(v1_u32_load(word, Ordering::Acquire), 2);
        assert_eq!(abi::net::net_sock_tcp_send_count(300, 73), Some(73));
        assert_eq!(abi::net::net_sock_tcp_send_count(300, 301), None);
        assert_eq!(abi::net::net_sock_tcp_send_count(300, 0), Some(300));
    }

    #[test]
    fn v1_server_publish_rx_ready_sock_id_updates_response_header_hint() {
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 4103, 0);
        init_producer_header_v1(resp_base, layout, 4103, 0);

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        assert_eq!(slot.publish_rx_ready_sock_id(7), Ok(7));
        let hdr = unsafe { &*(resp_base as *const NetSockRingHeaderV1) };
        assert_eq!(v1_u32_load(&hdr.rx_ready_sock_id, Ordering::Acquire), 7);

        assert_eq!(
            slot.publish_rx_ready_sock_id(abi::net::NET_SOCK_V1_RX_READY_NONE),
            Ok(abi::net::NET_SOCK_V1_RX_READY_NONE)
        );
        assert_eq!(
            v1_u32_load(&hdr.rx_ready_sock_id, Ordering::Acquire),
            abi::net::NET_SOCK_V1_RX_READY_NONE
        );
    }

    #[test]
    fn v1_push_pop_roundtrip() {
        let _guard = RING_API_TEST_LOCK.lock();
        // Its notifications signal event 1 of the shared test event counters.
        let _client = super::super::V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let buf = alloc_ring_buf();
        let base = buf.as_usize();
        init_producer_header_v1(base, layout, 1, 0);
        install_test_doorbell_cap_v1(base as *mut NetSockRingHeaderV1);
        // Host unit tests must not emit serial via exokernel syscall path.
        REQ_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        msg.req_id = 123;
        msg.trace_id = 0x1122_3344_5566_7788;
        msg.sock_id = 7;
        msg.dst_ip = [10, 0, 2, 2];
        msg.dst_port = 10002;
        msg.payload_len = 3;
        msg.payload[..3].copy_from_slice(b"abc");

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);

        let req_id = push_ring_msg_v1(
            base,
            layout,
            &msg,
            &doorbell_cache,
            &doorbell_gov,
            &log_count,
            "req",
        )
        .expect("push ok");
        assert_eq!(req_id, msg.req_id);

        let mut out = NetSockRpcMsg::default();
        pop_ring_msg_v1(base, layout, &mut out).expect("pop ok");
        assert_eq!(out.req_id, msg.req_id);
        assert_eq!(out.trace_id, msg.trace_id);
        assert_eq!(out.sock_id, msg.sock_id);
        assert_eq!(out.dst_ip, msg.dst_ip);
        assert_eq!(out.dst_port, msg.dst_port);
        assert_eq!(out.payload_len, msg.payload_len);
        assert_eq!(&out.payload[..3], b"abc");
    }

    #[test]
    fn v1_send_response_rejects_loaded_owner_handoff() {
        let _guard = RING_API_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 1, 7);
        init_producer_header_v1(resp_base, layout, 1, 7);
        install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        slot.try_load_resp_doorbell()
            .expect("load initial owner and response cap");

        let hdr = unsafe { &mut *(resp_base as *mut NetSockRingHeaderV1) };
        v1_u32_store(&hdr.client_pid, 2, Ordering::Release);
        v1_u32_store(&hdr.client_net_namespace, 9, Ordering::Release);

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        assert_eq!(slot.send_response(&msg), Err(Error::NotFound));
        assert_eq!(slot.response_owner_matches_loaded(), Ok(false));
    }

    #[test]
    fn v1_try_load_resp_doorbell_rejects_req_resp_owner_mix() {
        let _guard = RING_API_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 2, 9);
        init_producer_header_v1(resp_base, layout, 1, 7);
        install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        assert_eq!(slot.try_load_resp_doorbell(), Err(Error::NotFound));
        assert!(slot.resp_doorbell_cache.lock().is_none());
        assert!(!slot.resp_owner_loaded);
    }

    #[test]
    fn v1_request_admission_keeps_new_owner_queued_until_notified_and_adopted() {
        let _guard = RING_API_TEST_LOCK.lock();
        // Its notifications signal event 1 of the shared test event counters.
        let _client = super::super::V1_CLIENT_TEST_LOCK.lock();
        for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
            let layout = layout_v1();
            let req_buf = alloc_ring_buf();
            let resp_buf = alloc_ring_buf();
            let req_base = req_buf.as_usize();
            let resp_base = resp_buf.as_usize();
            init_producer_header_v1(req_base, layout, 4103, 7);
            init_producer_header_v1(resp_base, layout, 4103, 7);
            install_test_doorbell_cap_v1(req_base as *mut NetSockRingHeaderV1);
            let msg = NetSockRpcMsg::new(NetSockOpcode::Bind);
            push_ring_msg_v1(
                req_base,
                layout,
                &msg,
                &Mutex::new(None),
                &Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative())),
                &AtomicUsize::new(0),
                "req",
            )
            .unwrap();
            let mut ipc = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
            ipc.slot_index = slot_index;
            let mut received = NetSockRpcMsg::default();
            // Both backends pass their adopted socket-state owner into this
            // production admission. A newer header cannot change that owner.
            for (pid, ns) in [(4102, 7), (4103, 0)] {
                assert_eq!(
                    ipc.try_recv_request_for_owner(&mut received, pid, ns),
                    Err(Error::NotFound)
                );
                assert_eq!(ipc.debug_req_snapshot_v1().unwrap().head, 0);
            }
            assert_eq!(
                ipc.try_recv_request_for_owner(&mut received, 4103, 7),
                Err(Error::IOError)
            );
            let hdr = unsafe { &mut *(resp_base as *mut NetSockRingHeaderV1) };
            hdr.doorbell_ready.store(1, Ordering::Release);
            assert_eq!(
                ipc.try_recv_request_for_owner(&mut received, 4103, 7),
                Err(Error::IOError)
            );
            install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);
            hdr.heartbeat_doorbell_packed = hdr.doorbell_packed;
            hdr.heartbeat_doorbell_mac = hdr.doorbell_mac;
            hdr.heartbeat_doorbell_ready.store(1, Ordering::Release);
            assert_eq!(
                ipc.try_recv_request_for_owner(&mut received, 4103, 7),
                Err(Error::IOError)
            );
            assert_eq!(ipc.debug_req_snapshot_v1().unwrap().head, 0);
            hdr.heartbeat_doorbell_ready.store(0, Ordering::Release);
            ipc.try_recv_request_for_owner(&mut received, 4103, 7)
                .unwrap();
            assert_eq!(received.req_id, msg.req_id);
            assert_eq!(received.trace_id, msg.trace_id);
            assert_eq!(ipc.debug_req_snapshot_v1().unwrap().head, 1);
        }
    }

    #[test]
    fn v1_every_backend_slot_requires_an_owned_response_notification() {
        let _guard = RING_API_TEST_LOCK.lock();
        // Its notifications signal event 1 of the shared test event counters.
        let _client = super::super::V1_CLIENT_TEST_LOCK.lock();
        for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
            let layout = layout_v1();
            let req_buf = alloc_ring_buf();
            let resp_buf = alloc_ring_buf();
            let req_base = req_buf.as_usize();
            let resp_base = resp_buf.as_usize();
            init_producer_header_v1(req_base, layout, 4102, 7);
            init_producer_header_v1(resp_base, layout, 4102, 7);
            let hdr = unsafe { &mut *(resp_base as *mut NetSockRingHeaderV1) };
            let mut ipc = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
            ipc.slot_index = slot_index;
            let msg = NetSockRpcMsg::new(NetSockOpcode::Bind);
            assert_eq!(ipc.send_response(&msg), Err(Error::IOError));
            assert_eq!(hdr.tail.load(Ordering::Acquire), 0);
            hdr.doorbell_ready.store(1, Ordering::Release);
            assert_eq!(ipc.send_response(&msg), Err(Error::IOError));
            assert_eq!(hdr.tail.load(Ordering::Acquire), 0);
            install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);
            hdr.heartbeat_doorbell_packed = hdr.doorbell_packed;
            hdr.heartbeat_doorbell_mac = hdr.doorbell_mac;
            hdr.heartbeat_doorbell_ready.store(1, Ordering::Release);
            assert_eq!(ipc.send_response(&msg), Err(Error::IOError));
            hdr.heartbeat_doorbell_ready.store(0, Ordering::Release);
            for observation in [
                Ok((4103, 4103)),
                Ok((4102, 4103)),
                Err(Error::PermissionDenied),
            ] {
                assert!(
                    ipc.try_load_resp_doorbell_with_observer(|_| observation)
                        .is_err()
                );
                assert!(!ipc.resp_owner_loaded);
                assert!(ipc.resp_doorbell_cache.lock().is_none());
                assert_eq!(hdr.tail.load(Ordering::Acquire), 0);
            }
            ipc.try_load_resp_doorbell_with_observer(|_| Ok((4102, 4102)))
                .unwrap();
            ipc.send_response_for_owner(&msg, 4102, 7)
                .expect("notified response");
            let mut received = NetSockRpcMsg::default();
            pop_ring_msg_v1(resp_base, layout, &mut received).unwrap();
            assert_eq!(received.req_id, msg.req_id);
            ipc.reset_response_ring_for_client_handoff(4103, 7);
            assert_eq!(
                ipc.send_response_for_owner(&msg, 4102, 7),
                Err(Error::NotFound)
            );
            assert_eq!(hdr.tail.load(Ordering::Acquire), 0);
        }
    }

    #[test]
    fn v1_try_load_heartbeat_doorbell_rejects_req_resp_owner_mix() {
        let _guard = RING_API_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 2, 9);
        init_producer_header_v1(resp_base, layout, 1, 7);
        install_test_heartbeat_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        assert_eq!(slot.try_load_heartbeat_doorbell(), Err(Error::NotFound));
        assert!(slot.heartbeat_doorbell_cache.lock().is_none());
    }

    #[test]
    fn v1_prepublished_owner_survives_backend_adoption_and_every_response_notifies() {
        let _guard = RING_API_TEST_LOCK.lock();
        // Its notifications signal event 1 of the shared test event counters.
        let _client = super::super::V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 4102, 7);
        init_producer_header_v1(resp_base, layout, 4102, 7);
        install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);
        let mut ipc = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        let cap = ipc.try_load_resp_doorbell().unwrap();
        let event_id = libos_common::eventtx::event_id_of(&cap);
        let baseline = super::super::test_eventtx_signals_total(event_id).unwrap();
        ipc.reset_response_ring_for_client_handoff(4102, 7);
        assert_eq!(ipc.try_load_resp_doorbell(), Ok(cap));

        let mut msg = NetSockRpcMsg::new(NetSockOpcode::Bind);
        msg.req_id = 1;
        ipc.send_response(&msg).unwrap();
        assert_eq!(
            super::super::test_eventtx_signals_total(event_id),
            Some(baseline + 1)
        );
        // A second caller subscribes after the first wake while the old
        // response is still resident. Its publication must signal as well.
        msg.req_id = 2;
        ipc.send_response_for_owner(&msg, 4102, 7).unwrap();
        assert_eq!(
            super::super::test_eventtx_signals_total(event_id),
            Some(baseline + 2)
        );
        TEST_SIGNAL_RING_DOORBELL_FAIL.set(true);
        msg.req_id = 3;
        assert_eq!(ipc.send_response(&msg), Err(Error::IOError));
        let mut out = NetSockRpcMsg::default();
        assert_eq!(
            pop_ring_msg_v1(resp_base, layout, &mut out),
            Err(Error::IOError)
        );
    }

    #[test]
    fn v1_handoff_scrub_clears_stale_response_ring_entries() {
        let _guard = RING_API_TEST_LOCK.lock();
        // Its notifications signal event 1 of the shared test event counters.
        let _client = super::super::V1_CLIENT_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 1, 7);
        init_producer_header_v1(resp_base, layout, 1, 7);
        install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);
        install_test_heartbeat_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);
        RESP_PUSH_LOG_COUNT_V1.store(9, Ordering::Relaxed);

        let doorbell_cache = Mutex::new(None);
        let doorbell_gov =
            Mutex::new(DoorbellGovernor::new(DoorbellGovernorConfig::conservative()));
        let log_count = AtomicUsize::new(0);
        let mut stale = NetSockRpcMsg::new(NetSockOpcode::Send);
        stale.req_id = 7;
        stale.trace_id = 77;
        stale.sock_id = 11;
        assert_eq!(
            push_ring_msg_v1(
                resp_base,
                layout,
                &stale,
                &doorbell_cache,
                &doorbell_gov,
                &log_count,
                "resp"
            ),
            Ok(7)
        );

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        slot.reset_response_ring_for_client_handoff(2, 9);

        let hdr = unsafe { &*(resp_base as *const NetSockRingHeaderV1) };
        assert_eq!(v1_u32_load(&hdr.client_pid, Ordering::Acquire), 2);
        assert_eq!(v1_u32_load(&hdr.client_net_namespace, Ordering::Acquire), 9);
        assert_eq!(v1_u32_load(&hdr.head, Ordering::Acquire), 0);
        assert_eq!(v1_u32_load(&hdr.tail, Ordering::Acquire), 0);
        assert_eq!(v1_u64_load(&hdr.seq, Ordering::Acquire), 0);
        assert_eq!(v1_u32_load(&hdr.doorbell_ready, Ordering::Acquire), 0);
        assert_eq!(
            v1_u32_load(&hdr.heartbeat_doorbell_ready, Ordering::Acquire),
            0
        );
        let entry = unsafe { &*ring_entry_ptr_v1(resp_base, 0, layout) };
        assert_eq!(
            v1_u32_load(&entry.status, Ordering::Acquire),
            NET_SOCK_STATUS_EMPTY
        );

        let mut out = NetSockRpcMsg::default();
        assert_eq!(
            pop_ring_msg_v1(resp_base, layout, &mut out),
            Err(Error::NotFound)
        );
    }

    #[test]
    fn tcp_close_v1_returns_ioerror_when_lane_closed_with_pending_close() {
        let pending = ClientPending::TcpClose {
            req_id: 11,
            sock_id: 22,
        };
        let observed =
            super::super::init::with_closed_client_pending_for_test(pending, || tcp_close_v1(22));
        assert_eq!(observed, Err(Error::IOError));
    }

    #[test]
    fn ensure_req_doorbell_published_rejects_corrupt_req_header_as_ioerror() {
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 1, 7);
        init_producer_header_v1(resp_base, layout, 1, 7);
        let hdr = unsafe { &mut *(req_base as *mut NetSockRingHeaderV1) };
        hdr.magic = 0;

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        assert_eq!(slot.ensure_req_doorbell_published(), Err(Error::IOError));
    }

    #[test]
    fn v1_send_response_surfaces_corrupt_request_header_as_ioerror() {
        let _guard = RING_API_TEST_LOCK.lock();
        let layout = layout_v1();
        let req_buf = alloc_ring_buf();
        let resp_buf = alloc_ring_buf();
        let req_base = req_buf.as_usize();
        let resp_base = resp_buf.as_usize();
        init_producer_header_v1(req_base, layout, 1, 7);
        init_producer_header_v1(resp_base, layout, 1, 7);
        install_test_doorbell_cap_v1(resp_base as *mut NetSockRingHeaderV1);

        let mut slot = NetSockServerIpcV1Slot::new_test(req_base, resp_base);
        slot.try_load_resp_doorbell()
            .expect("load initial owner and response cap");

        let req_hdr = unsafe { &mut *(req_base as *mut NetSockRingHeaderV1) };
        req_hdr.magic = 0;

        let msg = NetSockRpcMsg::new(NetSockOpcode::Send);
        assert_eq!(slot.send_response(&msg), Err(Error::IOError));
        assert_eq!(slot.response_owner_matches_loaded(), Err(Error::IOError));
    }
}
