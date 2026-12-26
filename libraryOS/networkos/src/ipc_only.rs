use abi::errno::{EAGAIN, ECONNREFUSED, EINVAL, ENOENT, EPERM};
use abi::net::{
    NET_QUEUE_HEALTH_VERSION_V1, NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
    NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1, NetCfgV1, NetCfgV2, NetQueueHealthV1,
    NetSockOpcode, NetworkSocketRequestConsumedV1, network_socket_payload_digest_v1,
    network_socket_request_consumed_seal_v1,
};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use kagiroi_compat_rt::net_socket::{NetSockRpcMsg, NetSockServerIpc, NetSockServerIpcV1Slot};
use libos_common::Error;
use libos_common::bootinfo::BootInfo;

use crate::dns_summary::{trace_dns_udp_payload_summary, trace_dns_udp_query_summary};
use crate::net::socket::NetSockState;
use crate::net::{Ipv4Addr, Ipv6Addr, NamespaceRoute, NetNamespacePolicy};
use crate::serial_println;
use crate::virtio::{
    V1PendingResponse, V1ResponseSendState, retry_pending_v1_response, send_or_defer_v1_response,
    trace_sent_v1_response,
};

const POLL_BUDGET: usize = 32;
const NET_UNAVAILABLE_ERRNO: i32 = -(ECONNREFUSED as i32);
const APP_SOCKET_SLOT_INDEX: usize = abi::net::NET_XCHAN_V1_SLOT_USER_APP;
static IPC_ONLY_SOCKET_REQUEST_CONSUMED_SEQ: AtomicU64 = AtomicU64::new(0);

fn trace_ipc_only_v1_request(slot_index: usize, req: &NetSockRpcMsg) {
    serial_println!(
        "[NET][sock] recv(v1) mode=ipc_only source=networkos_service slot={} opcode={} req_id={} trace_id={} sock_id={} local_port={} dst_port={} payload_len={}",
        slot_index,
        req.opcode,
        req.req_id,
        req.trace_id,
        req.sock_id,
        req.local_port,
        req.dst_port,
        req.payload_len
    );
}

fn trace_ipc_only_v1_response(slot_index: usize, resp: &NetSockRpcMsg) {
    serial_println!(
        "[NET][sock] send(v1) mode=ipc_only source=networkos_service slot={} opcode={} req_id={} trace_id={} status={} errno={} sock_id={} payload_len={}",
        slot_index,
        resp.opcode,
        resp.req_id,
        resp.trace_id,
        if resp.errno == 0 { "ok" } else { "error" },
        resp.errno,
        resp.sock_id,
        resp.payload_len
    );
}

fn ipc_only_v1_request_remote_port(req: &NetSockRpcMsg) -> u16 {
    match NetSockOpcode::from_raw(req.opcode) {
        Some(NetSockOpcode::TcpOpen6 | NetSockOpcode::Send6) => {
            let len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
            if len >= 18 {
                u16::from_be_bytes([req.payload[16], req.payload[17]])
            } else {
                0
            }
        }
        Some(NetSockOpcode::Recv | NetSockOpcode::RecvAvailable | NetSockOpcode::Recv6) => {
            req.src_port
        }
        _ => req.dst_port,
    }
}

fn ipc_only_v1_request_consumed_witness(
    slot_index: usize,
    req: &NetSockRpcMsg,
    req_head: u32,
    req_tail: u32,
    client_pid: u32,
    client_net_ns: u32,
) -> NetworkSocketRequestConsumedV1 {
    let payload_len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
    let sequence = IPC_ONLY_SOCKET_REQUEST_CONSUMED_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    network_socket_request_consumed_seal_v1(NetworkSocketRequestConsumedV1 {
        version: NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1,
        slot_index: slot_index as u32,
        opcode: req.opcode,
        namespace_id: client_net_ns,
        client_pid,
        socket_id: req.sock_id,
        local_port: req.local_port,
        remote_port: ipc_only_v1_request_remote_port(req),
        req_id: req.req_id,
        trace_id: req.trace_id,
        req_head,
        req_tail,
        payload_len: payload_len as u32,
        source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence,
        payload_digest: network_socket_payload_digest_v1(&req.payload[..payload_len]),
        event_digest: Default::default(),
        witness_digest: Default::default(),
    })
}

fn emit_ipc_only_v1_request_consumed(
    slot_index: usize,
    req: &NetSockRpcMsg,
    req_head: u32,
    req_tail: u32,
    client_pid: u32,
    client_net_ns: u32,
) {
    let witness = ipc_only_v1_request_consumed_witness(
        slot_index,
        req,
        req_head,
        req_tail,
        client_pid,
        client_net_ns,
    );
    crate::trace::emit_network_socket_request_consumed(&witness);
}

fn ipc_only_v1_pending_response(
    ipc: &NetSockServerIpcV1Slot,
    resp: NetSockRpcMsg,
) -> V1PendingResponse {
    V1PendingResponse::new(resp).with_expected_owner(ipc.loaded_response_owner_snapshot())
}

fn ipc_only_v1_send_pending_response(
    ipc: &mut NetSockServerIpcV1Slot,
    pending: &V1PendingResponse,
) -> Result<(), Error> {
    match pending.expected_owner {
        Some((pid, net_ns)) => ipc
            .send_response_for_owner(&pending.msg, pid, net_ns)
            .map(|_| ()),
        None => ipc.send_response(&pending.msg).map(|_| ()),
    }
}

pub(crate) struct NetIpcOnly {
    v0: Option<NetSockServerIpc>,
    v0_state: NetSockState,
    v1_slots: Vec<NetSockServerIpcV1Slot>,
    // NetSockState is large; boxing avoids large contiguous reallocations.
    v1_states: Vec<Box<NetSockState>>,
    v1_resp_pending: Vec<Option<V1PendingResponse>>,
    #[cfg(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    ))]
    turns: crate::resident_control::Control,
    wake_pid: u32,
    logged: bool,
}

impl NetIpcOnly {
    pub(crate) fn new(boot_info: &BootInfo) -> Result<Self, Error> {
        let v0 = match NetSockServerIpc::new(boot_info as *const BootInfo) {
            Ok(ipc) => Some(ipc),
            Err(Error::NotFound) => None,
            Err(err) => return Err(err),
        };
        let mut v1_slots: Vec<NetSockServerIpcV1Slot> = Vec::new();
        let mut v1_states: Vec<Box<NetSockState>> = Vec::new();
        for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
            match NetSockServerIpcV1Slot::new(boot_info as *const BootInfo, slot_index) {
                Ok(ipc) => {
                    v1_slots.push(ipc);
                    v1_states.push(Box::new(NetSockState::new()));
                }
                Err(Error::NotFound) => continue,
                Err(err) => return Err(err),
            }
        }
        let v1_slot_count = v1_slots.len();
        Ok(Self {
            v0,
            v0_state: NetSockState::new(),
            v1_slots,
            v1_states,
            v1_resp_pending: vec![None; v1_slot_count],
            wake_pid: 0,
            logged: false,
            #[cfg(all(
                feature = "resident-images",
                target_os = "none",
                target_arch = "aarch64"
            ))]
            turns: Default::default(),
        })
    }

    /// A response whose client lane was full waits for a retry. Nothing
    /// signals NetworkOS when the client drains that lane, so the idle wait
    /// must end on a deadline while one is held.
    pub(crate) fn response_retry_pending(&self) -> bool {
        self.v1_resp_pending.iter().any(Option::is_some)
    }

    pub(crate) fn take_wake_pid(&mut self) -> Option<u32> {
        let pid = self.wake_pid;
        self.wake_pid = 0;
        if pid != 0 { Some(pid) } else { None }
    }

    #[cfg(all(
        feature = "resident-images",
        target_os = "none",
        target_arch = "aarch64"
    ))]
    pub(crate) fn selected_image(&mut self, server: &Offline) -> bool {
        self.turns.retire_closed(&server.local);
        self.turns.secondary()
    }
    pub(crate) fn poll(&mut self, _server: &Offline) -> bool {
        if !self.logged {
            self.logged = true;
            serial_println!("[NET][sock] ipc-only mode (virtio-net unavailable)");
        }
        let mut did_work = false;
        let mut wake_pid = self.wake_pid;
        if let Some(ipc) = self.v0.as_mut() {
            for _ in 0..POLL_BUDGET {
                let mut req = NetSockRpcMsg::default();
                match ipc.try_recv_request(&mut req) {
                    Ok(()) => {
                        did_work = true;
                        let resp = handle_req(&mut self.v0_state, &req);
                        if let Err(err) = ipc.send_response(&resp) {
                            serial_println!("[NET][sock] ipc-only send_response err={:?}", err);
                            break;
                        }
                    }
                    Err(Error::NotFound) => break,
                    Err(_) => break,
                }
            }
        }

        for (idx, ipc) in self.v1_slots.iter_mut().enumerate() {
            if let Err(err) = ipc.ensure_req_doorbell_published() {
                serial_println!(
                    "[NET][sock] ipc-only req doorbell(v1) slot={} err={:?}",
                    ipc.slot_index(),
                    err
                );
                continue;
            }
            let (client_pid, client_net_ns) = match ipc.request_owner_if_ready() {
                Ok(Some(owner)) => owner,
                Ok(None) => continue,
                Err(err) => {
                    ipc.fail_close_response_lane();
                    serial_println!(
                        "[NET][sock] ipc-only req owner(v1) slot={} err={:?}",
                        ipc.slot_index(),
                        err
                    );
                    continue;
                }
            };
            let state = match self.v1_states.get_mut(idx) {
                Some(s) => s,
                None => continue,
            };
            if state.client_pid != client_pid || state.net_ns != client_net_ns {
                let cleared_resp = self.v1_resp_pending[idx].take().is_some();
                let response_owner_matches = ipc
                    .response_owner_matches(client_pid, client_net_ns)
                    .unwrap_or(false);
                if !response_owner_matches {
                    ipc.reset_response_ring_for_client_handoff(client_pid, client_net_ns);
                }
                state.set_client_identity(client_pid, client_net_ns);
                if cleared_resp {
                    serial_println!(
                        "[NET][sock] ipc-only v1 slot={} cleared stale pending on client handoff pid={} ns=0x{:x}",
                        ipc.slot_index(),
                        client_pid,
                        client_net_ns
                    );
                }
            }
            if let Err(err) = ipc.try_load_resp_doorbell() {
                serial_println!(
                    "[NET][sock] ipc-only resp doorbell(v1) slot={} err={:?}",
                    ipc.slot_index(),
                    err
                );
                continue;
            }
            let pending_before = self.v1_resp_pending[idx];
            let resend = {
                let pending_slot = &mut self.v1_resp_pending[idx];
                retry_pending_v1_response(pending_slot, |resp| {
                    ipc_only_v1_send_pending_response(ipc, resp)
                })
            };
            match resend {
                Ok(V1ResponseSendState::Idle) => {}
                Ok(V1ResponseSendState::Sent) => {
                    if let Some(resp) = pending_before {
                        trace_ipc_only_v1_response(ipc.slot_index(), &resp.msg);
                        trace_sent_v1_response(ipc.slot_index(), &resp.msg);
                        ipc_only_v1_record_response_handoff(
                            &mut wake_pid,
                            ipc.slot_index(),
                            state.client_pid,
                            &resp.msg,
                        );
                        #[cfg(all(
                            feature = "resident-images",
                            target_os = "none",
                            target_arch = "aarch64"
                        ))]
                        if self.turns.published(&resp.msg) {
                            self.wake_pid = wake_pid;
                            return true;
                        }
                    }
                    did_work = true;
                    continue;
                }
                Ok(V1ResponseSendState::DeferredWouldBlock) => continue,
                Err(Error::NotFound) => match ipc.response_owner_matches_loaded() {
                    Ok(false) => {
                        ipc.invalidate_resp_doorbell_cache();
                        continue;
                    }
                    Ok(true) => {
                        self.v1_resp_pending[idx] = None;
                        ipc.fail_close_response_lane();
                        serial_println!(
                            "[NET][sock] ipc-only resend_response(v1) unexpected NotFound slot={}",
                            ipc.slot_index()
                        );
                        continue;
                    }
                    Err(err) => {
                        ipc.fail_close_response_lane();
                        serial_println!(
                            "[NET][sock] ipc-only resend_response(v1) owner check err slot={} err={:?}",
                            ipc.slot_index(),
                            err
                        );
                        continue;
                    }
                },
                Err(err) => {
                    ipc.fail_close_response_lane();
                    serial_println!(
                        "[NET][sock] ipc-only resend_response(v1) slot={} err={:?}",
                        ipc.slot_index(),
                        err
                    );
                    continue;
                }
            }
            for _ in 0..POLL_BUDGET {
                let mut req = NetSockRpcMsg::default();
                match ipc.try_recv_request_for_owner(&mut req, state.client_pid, state.net_ns) {
                    Ok(()) => {
                        did_work = true;
                        let (req_head, req_tail) = match ipc.debug_req_snapshot_v1() {
                            Ok(snap) => (snap.head, snap.tail),
                            Err(_) => (0, 0),
                        };
                        emit_ipc_only_v1_request_consumed(
                            ipc.slot_index(),
                            &req,
                            req_head,
                            req_tail,
                            client_pid,
                            client_net_ns,
                        );
                        trace_ipc_only_v1_request(ipc.slot_index(), &req);
                        #[cfg(all(
                            feature = "resident-images",
                            target_os = "none",
                            target_arch = "aarch64"
                        ))]
                        let resp = if req.opcode == abi::net::resident::OPCODE {
                            self.turns.answer(
                                ipc.slot_index(),
                                client_pid,
                                client_net_ns,
                                &req,
                                &_server.local,
                                crate::resident_control::identity,
                            )
                        } else {
                            handle_req(state, &req)
                        };
                        #[cfg(not(all(
                            feature = "resident-images",
                            target_os = "none",
                            target_arch = "aarch64"
                        )))]
                        let resp = handle_req(state, &req);
                        let resp_for_trace = resp;
                        let send_res = {
                            let pending_slot = &mut self.v1_resp_pending[idx];
                            let pending = ipc_only_v1_pending_response(ipc, resp);
                            send_or_defer_v1_response(pending_slot, pending, |msg| {
                                ipc_only_v1_send_pending_response(ipc, msg)
                            })
                        };
                        match send_res {
                            Ok(V1ResponseSendState::Sent) => {
                                trace_ipc_only_v1_response(ipc.slot_index(), &resp_for_trace);
                                trace_sent_v1_response(ipc.slot_index(), &resp_for_trace);
                                ipc_only_v1_record_response_handoff(
                                    &mut wake_pid,
                                    ipc.slot_index(),
                                    state.client_pid,
                                    &resp_for_trace,
                                );
                                #[cfg(all(
                                    feature = "resident-images",
                                    target_os = "none",
                                    target_arch = "aarch64"
                                ))]
                                if self.turns.published(&resp_for_trace) {
                                    self.wake_pid = wake_pid;
                                    return true;
                                }
                            }
                            Ok(V1ResponseSendState::DeferredWouldBlock) => break,
                            Ok(V1ResponseSendState::Idle) => break,
                            Err(Error::NotFound) => match ipc.response_owner_matches_loaded() {
                                Ok(false) => {
                                    ipc.invalidate_resp_doorbell_cache();
                                    break;
                                }
                                Ok(true) => {
                                    self.v1_resp_pending[idx] = None;
                                    ipc.fail_close_response_lane();
                                    serial_println!(
                                        "[NET][sock] ipc-only send_response(v1) unexpected NotFound slot={}",
                                        ipc.slot_index()
                                    );
                                    break;
                                }
                                Err(err) => {
                                    ipc.fail_close_response_lane();
                                    serial_println!(
                                        "[NET][sock] ipc-only send_response(v1) owner check err slot={} err={:?}",
                                        ipc.slot_index(),
                                        err
                                    );
                                    break;
                                }
                            },
                            Err(err) => {
                                ipc.fail_close_response_lane();
                                serial_println!(
                                    "[NET][sock] ipc-only send_response(v1) slot={} err={:?}",
                                    ipc.slot_index(),
                                    err
                                );
                                break;
                            }
                        }
                    }
                    Err(Error::NotFound) => break,
                    Err(_) => break,
                }
            }
        }
        self.wake_pid = wake_pid;
        did_work
    }
}

fn ipc_only_v1_should_replace_wake_pid(current_wake_pid: u32, slot_index: usize) -> bool {
    current_wake_pid == 0 || slot_index == APP_SOCKET_SLOT_INDEX
}

fn ipc_only_v1_record_response_handoff(
    wake_pid: &mut u32,
    slot_index: usize,
    client_pid: u32,
    resp: &NetSockRpcMsg,
) -> bool {
    if client_pid == 0 {
        return false;
    }
    if ipc_only_v1_should_replace_wake_pid(*wake_pid, slot_index) {
        *wake_pid = client_pid;
    }
    if slot_index == APP_SOCKET_SLOT_INDEX {
        #[cfg(not(test))]
        {
            serial_println!(
                "[NET][sock] response_handoff(v1) slot={} client_pid={} req_id={} trace_id={} sock_id={} waitset_bits=0x{:x}",
                slot_index,
                client_pid,
                resp.req_id,
                resp.trace_id,
                resp.sock_id,
                abi::waitset::WAITSET_IPC_STOR
            );
        }
        #[cfg(test)]
        let _ = resp;
    }
    true
}

include!("socket_request.rs");

/// Stage B4-2: a datagram request of a network connection, answered from the
/// connection's own state, with the socket a loopback send delivered to.
/// A socket (an explicit bind, or the implicit bind of a send on socket 0)
/// takes a port no other client holds (`Uplink::taken`) and its answer names
/// the port. A send goes by the namespace's route: denied, to a socket of
/// the connection's own state (loopback; a datagram no socket takes is
/// dropped, as Linux drops it), or out of the NIC (`Uplink`, stage B4-2b).
/// Receiving and closing are answered as the v1 slots answer them here.
pub(crate) fn serve_datagram(
    state: &mut NetSockState,
    req: &NetSockRpcMsg,
    uplink: &mut impl crate::connection::Uplink,
    bulk: &mut crate::connection::Bulk<'_>,
) -> (NetSockRpcMsg, Option<u32>) {
    match NetSockOpcode::from_raw(req.opcode) {
        Some(op @ (NetSockOpcode::Bind | NetSockOpcode::Bind6)) => {
            let mut resp = handle_req_answer(req);
            let ipv6 = op == NetSockOpcode::Bind6;
            match state
                .alloc_socket_unshared(req.local_port, ipv6, |port, ipv6| uplink.taken(port, ipv6))
            {
                Ok(sock_id) => {
                    resp.sock_id = sock_id;
                    resp.local_port = local_port_of(state, sock_id);
                }
                Err(errno) => resp.errno = errno,
            }
            (resp, None)
        }
        Some(NetSockOpcode::Send) => connection_send(state, req, false, uplink, bulk.input),
        Some(NetSockOpcode::Send6) => connection_send(state, req, true, uplink, bulk.input),
        Some(op @ (NetSockOpcode::Recv | NetSockOpcode::Recv6)) if state.is_connection() => (
            connection_recv(state, req, op == NetSockOpcode::Recv6, bulk),
            None,
        ),
        Some(NetSockOpcode::RecvAvailable) if state.is_connection() => {
            let mut resp = handle_req_answer(req);
            match state.slot_mut_by_sock_id(req.sock_id) {
                Some(slot) if !slot.ipv6 => {
                    resp.local_port = slot.local_port;
                    resp.payload_len = slot.whole.front().map_or(0, |datagram| {
                        datagram.bytes.len().min(u16::MAX as usize) as u16
                    });
                }
                Some(_) => resp.errno = -(EINVAL as i32),
                None => resp.errno = -(ENOENT as i32),
            }
            (resp, None)
        }
        _ => (handle_req(state, req), None),
    }
}

/// The largest UDP payload this NIC sends in one frame (no fragmentation).
const UDP4_FRAME_PAYLOAD: usize = 1500 - 20 - 8;
const UDP6_FRAME_PAYLOAD: usize = 1500 - 40 - 8;

/// A receive of a network connection's socket (stage B4-2c): the oldest
/// whole datagram, into the bulk room the request offers, or inline when no
/// room is offered and it fits; one that fits neither stays queued
/// (`EMSGSIZE`), never cut.
fn connection_recv(
    state: &mut NetSockState,
    req: &NetSockRpcMsg,
    ipv6: bool,
    bulk: &mut crate::connection::Bulk<'_>,
) -> NetSockRpcMsg {
    let mut resp = handle_req_answer(req);
    let Some(slot) = state.slot_mut_by_sock_id(req.sock_id) else {
        resp.errno = -(ENOENT as i32);
        return resp;
    };
    if slot.ipv6 != ipv6 {
        resp.errno = -(EINVAL as i32);
        return resp;
    }
    let inline_room = if ipv6 {
        resp.payload.len() - 18
    } else {
        resp.payload.len()
    };
    let Some(len) = slot.whole.front().map(|datagram| datagram.bytes.len()) else {
        resp.errno = -(EAGAIN as i32);
        return resp;
    };
    let to_bulk = bulk.room != 0;
    if (to_bulk && len > bulk.room) || (!to_bulk && len > inline_room) {
        resp.errno = -(abi::errno::EMSGSIZE as i32);
        return resp;
    }
    let datagram = slot.take_whole().expect("the front datagram");
    resp.errno = 0;
    resp.src_port = datagram.src_port;
    let header = if ipv6 {
        resp.payload[..16].copy_from_slice(&datagram.src_ip);
        resp.payload[16..18].copy_from_slice(&datagram.src_port.to_be_bytes());
        18
    } else {
        resp.src_ip.copy_from_slice(&datagram.src_ip[..4]);
        0
    };
    if to_bulk {
        bulk.output.extend_from_slice(&datagram.bytes);
        resp.payload_len = header as u16;
    } else {
        resp.payload[header..header + len].copy_from_slice(&datagram.bytes);
        resp.payload_len = (header + len) as u16;
    }
    resp
}

fn handle_req_answer(req: &NetSockRpcMsg) -> NetSockRpcMsg {
    NetSockRpcMsg {
        opcode: req.opcode,
        req_id: req.req_id,
        trace_id: req.trace_id,
        sock_id: req.sock_id,
        ..NetSockRpcMsg::default()
    }
}

fn local_port_of(state: &mut NetSockState, sock_id: u32) -> u16 {
    state
        .slot_mut_by_sock_id(sock_id)
        .map_or(0, |slot| slot.local_port)
}

/// A UDP send of a network connection (`serve_datagram`): the datagram is
/// the request's bulk bytes when it carries any (stage B4-2c), else its
/// inline payload (after the IPv6 destination).
fn connection_send(
    state: &mut NetSockState,
    req: &NetSockRpcMsg,
    ipv6: bool,
    uplink: &mut impl crate::connection::Uplink,
    bulk: &[u8],
) -> (NetSockRpcMsg, Option<u32>) {
    let mut resp = handle_req_answer(req);
    let inline_payload = req_payload(req);
    // IPv6: the destination address and port lead the payload.
    if ipv6 && inline_payload.len() < 18 {
        resp.errno = -(EINVAL as i32);
        return (resp, None);
    }
    let (sock_id, created) = if req.sock_id == 0 {
        match state.alloc_socket_unshared(0, ipv6, |port, ipv6| uplink.taken(port, ipv6)) {
            Ok(sock_id) => (sock_id, true),
            Err(errno) => {
                resp.errno = errno;
                return (resp, None);
            }
        }
    } else {
        match state.slot_mut_by_sock_id(req.sock_id) {
            Some(slot) if slot.ipv6 == ipv6 => (req.sock_id, false),
            Some(_) => {
                resp.errno = -(abi::errno::EAFNOSUPPORT as i32);
                return (resp, None);
            }
            None => {
                resp.errno = -(ENOENT as i32);
                return (resp, None);
            }
        }
    };
    let src_port = local_port_of(state, sock_id);
    let policy = NetNamespacePolicy::new(state.net_ns);
    let mut receiver = None;
    resp.errno = if ipv6 {
        let (dst_ip, dst_port) = parse_v6_destination(req);
        let payload = if bulk.is_empty() {
            &inline_payload[18..]
        } else {
            bulk
        };
        trace_dns_udp_query_summary("connection-send6", src_port, dst_port, payload);
        resp.dst_port = dst_port;
        match policy.route_ipv6(Ipv6Addr(dst_ip)) {
            NamespaceRoute::Deny => -(EPERM as i32),
            NamespaceRoute::Loopback => {
                const LOOPBACK: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
                receiver = state.ingest_udp6_with_sock_id(dst_port, LOOPBACK, src_port, payload);
                0
            }
            NamespaceRoute::External if payload.len() > UDP6_FRAME_PAYLOAD => {
                -(abi::errno::EMSGSIZE as i32)
            }
            NamespaceRoute::External => uplink.send6(src_port, dst_ip, dst_port, payload),
        }
    } else {
        let payload = if bulk.is_empty() {
            inline_payload
        } else {
            bulk
        };
        trace_dns_udp_query_summary("connection-send4", src_port, req.dst_port, payload);
        resp.dst_port = req.dst_port;
        match policy.route_ipv4(Ipv4Addr(req.dst_ip)) {
            NamespaceRoute::Deny => -(EPERM as i32),
            NamespaceRoute::Loopback => {
                receiver =
                    state.ingest_udp4_with_sock_id(req.dst_port, [127, 0, 0, 1], src_port, payload);
                0
            }
            NamespaceRoute::External if payload.len() > UDP4_FRAME_PAYLOAD => {
                -(abi::errno::EMSGSIZE as i32)
            }
            NamespaceRoute::External => uplink.send4(src_port, req.dst_ip, req.dst_port, payload),
        }
    };
    let (bound, port) = state.finish_udp_send(sock_id, created, resp.errno);
    if created {
        resp.sock_id = bound;
        resp.local_port = port;
    } else {
        resp.local_port = src_port;
    }
    (resp, receiver)
}

/// The no-NIC side of the network connections (stage B4-1, B4-2): control
/// answers as the v1 slots get them here, no port held outside the
/// connections, and no route out.
pub(crate) struct Offline {
    local: crate::net::local_tcp::LocalTcp,
}

impl Offline {
    pub(crate) const fn new() -> Self {
        Self {
            local: crate::net::local_tcp::LocalTcp::new(),
        }
    }
}

impl crate::connection::Server for Offline {
    fn control(
        &mut self,
        state: &mut NetSockState,
        _: crate::connection::Peer,
        req: &NetSockRpcMsg,
    ) -> Option<NetSockRpcMsg> {
        serve_connection(state, req)
    }
    /// Only the namespace's existing loopback route. There is no fallback
    /// transport for an external address or a socket held by another owner.
    fn tcp(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        req: &NetSockRpcMsg,
        bulk: &mut crate::connection::Bulk<'_>,
        kernel: &mut dyn crate::connection::Kernel,
    ) -> Option<NetSockRpcMsg> {
        self.local
            .serve_connection(id, namespace, requester, req, bulk, kernel)
    }
    fn release(&mut self, id: u64, namespace: u32, sock: u32) {
        let _ = self.local.close(
            crate::net::connection_local::local_owner(id, namespace),
            sock,
        );
    }
    fn facts(&self, id: u64, namespace: u32, sock: u32) -> Option<abi::net::SocketFactsV1> {
        self.local.facts(
            crate::net::connection_local::local_owner(id, namespace),
            sock,
        )
    }
    fn ended(&mut self, id: u64, namespace: u32) {
        self.local
            .release_client(crate::net::connection_local::local_owner(id, namespace));
    }
    fn sockets(&self, id: u64, namespace: u32, each: &mut dyn FnMut(u32, u32, u64)) {
        self.local.connection_sockets(id, namespace, each);
    }
    fn detail(&self, _: u64, _: &mut alloc::string::String) {}
}

impl crate::connection::Uplink for Offline {
    fn taken(&self, _: u16, _: bool) -> bool {
        false
    }
    fn send4(&mut self, _: u16, _: [u8; 4], _: u16, _: &[u8]) -> i32 {
        NET_UNAVAILABLE_ERRNO
    }
    fn send6(&mut self, _: u16, _: [u8; 16], _: u16, _: &[u8]) -> i32 {
        NET_UNAVAILABLE_ERRNO
    }
}

/// Stage B4-1: the control requests a network connection serves without a
/// NIC, as the v1 slots answer them here (`crate::connection`).
pub(crate) fn serve_connection(
    state: &mut NetSockState,
    req: &NetSockRpcMsg,
) -> Option<NetSockRpcMsg> {
    crate::connection::control_request(req).then(|| handle_req(state, req))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(op: NetSockOpcode) -> NetSockRpcMsg {
        NetSockRpcMsg::new(op)
    }

    #[test]
    fn non_root_namespace_denies_external_udp_and_delivers_loopback() {
        let mut state = NetSockState::new();
        state.set_client_identity(2, 1);

        let mut bind = msg(NetSockOpcode::Bind);
        bind.local_port = 12001;
        let bind_resp = handle_req(&mut state, &bind);
        assert_eq!(bind_resp.errno, 0);
        assert_eq!(bind_resp.trace_id, bind.trace_id);
        assert_ne!(bind_resp.sock_id, 0);

        let mut denied = msg(NetSockOpcode::Send);
        denied.sock_id = bind_resp.sock_id;
        denied.dst_ip = [10, 0, 2, 2];
        denied.dst_port = 12001;
        denied.payload_len = 3;
        denied.payload[..3].copy_from_slice(b"ext");
        let denied_resp = handle_req(&mut state, &denied);
        assert_eq!(denied_resp.errno, -(EPERM as i32));

        let mut loopback = msg(NetSockOpcode::Send);
        loopback.sock_id = bind_resp.sock_id;
        loopback.dst_ip = [127, 0, 0, 1];
        loopback.dst_port = 12001;
        loopback.payload_len = 4;
        loopback.payload[..4].copy_from_slice(b"loop");
        let loopback_resp = handle_req(&mut state, &loopback);
        assert_eq!(loopback_resp.errno, 0);

        let mut recv = msg(NetSockOpcode::Recv);
        recv.sock_id = bind_resp.sock_id;
        let recv_resp = handle_req(&mut state, &recv);
        assert_eq!(recv_resp.errno, 0);
        assert_eq!(recv_resp.src_ip, [127, 0, 0, 1]);
        assert_eq!(recv_resp.src_port, 12001);
        assert_eq!(
            &recv_resp.payload[..usize::from(recv_resp.payload_len)],
            b"loop"
        );
    }

    #[test]
    fn recv_available_reports_front_udp_datagram_without_consuming() {
        let mut state = NetSockState::new();
        state.set_client_identity(2, 0);

        let mut bind = msg(NetSockOpcode::Bind);
        bind.local_port = 12002;
        let bind_resp = handle_req(&mut state, &bind);
        assert_eq!(bind_resp.errno, 0);

        assert!(state.ingest_udp4(12002, [127, 0, 0, 1], 53, b"dns-response"));

        let mut available = msg(NetSockOpcode::RecvAvailable);
        available.sock_id = bind_resp.sock_id;
        let available_resp = handle_req(&mut state, &available);
        assert_eq!(available_resp.errno, 0);
        assert_eq!(available_resp.payload_len as usize, b"dns-response".len());

        let slot = state.slot_mut_by_sock_id(bind_resp.sock_id).unwrap();
        assert_eq!(slot.rxq.len(), 1);
        let dat = slot.rxq.front().unwrap();
        assert_eq!(dat.len as usize, b"dns-response".len());
        assert_eq!(&dat.payload[..usize::from(dat.len)], b"dns-response");
    }

    #[test]
    fn ipc_only_v1_consumed_witness_preserves_tcp_open_boundary() {
        let mut req = msg(NetSockOpcode::TcpOpen);
        req.req_id = 25;
        req.trace_id = 25;
        req.dst_ip = [10, 0, 2, 2];
        req.dst_port = 443;

        let witness = ipc_only_v1_request_consumed_witness(
            abi::net::NET_XCHAN_V1_SLOT_USER_APP,
            &req,
            1,
            1,
            4118,
            0,
        );

        assert_eq!(
            witness.version,
            abi::net::NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1
        );
        assert_eq!(
            witness.slot_index,
            abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32
        );
        assert_eq!(witness.opcode, NetSockOpcode::TcpOpen as u32);
        assert_eq!(witness.req_id, 25);
        assert_eq!(witness.trace_id, 25);
        assert_eq!(witness.client_pid, 4118);
        assert_eq!(witness.remote_port, 443);
        assert_eq!(
            witness.source,
            abi::net::NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT
        );
        assert_ne!(witness.event_digest.as_bytes(), &[0; 32]);
        assert_ne!(witness.witness_digest.as_bytes(), &[0; 32]);
    }

    #[test]
    fn ipc_only_v1_wake_pid_prefers_app_slot_handoff() {
        let mut wake_pid = 42;
        let resp = msg(NetSockOpcode::Bind);

        assert!(ipc_only_v1_record_response_handoff(
            &mut wake_pid,
            abi::net::NET_XCHAN_V1_SLOT_NETWORK,
            100,
            &resp
        ));
        assert_eq!(wake_pid, 42);

        assert!(ipc_only_v1_record_response_handoff(
            &mut wake_pid,
            abi::net::NET_XCHAN_V1_SLOT_USER_APP,
            200,
            &resp
        ));
        assert_eq!(wake_pid, 200);
    }

    #[test]
    fn ipc_only_v1_response_handoff_requires_client_identity() {
        let mut wake_pid = 0;
        let resp = msg(NetSockOpcode::Bind);

        assert!(!ipc_only_v1_record_response_handoff(
            &mut wake_pid,
            abi::net::NET_XCHAN_V1_SLOT_USER_APP,
            0,
            &resp
        ));
        assert_eq!(wake_pid, 0);
    }
}
