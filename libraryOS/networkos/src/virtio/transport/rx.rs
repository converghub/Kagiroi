use super::status::{STATUS_MAX_PAYLOAD, write_error_response};
use super::*;
use crate::dns_summary::trace_dns_udp_payload_summary;
use core::sync::atomic::AtomicUsize;
const DIAGNOSTICS_SLOT_INDEX: usize = libos_common::spawn_policy::NET_SLOT_DIAGNOSTICS;
const DIAGNOSTICSOS_PID: u32 = libos_common::spawn_policy::DIAGNOSTICSOS_PID;

fn ingest_udp4_v1_slots(
    sock_state_v1: &mut [Box<NetSockState>],
    dst_port: u16,
    src_ip: [u8; 4],
    src_port: u16,
    payload: &[u8],
) -> Option<(usize, u32)> {
    if let Some(st) = sock_state_v1.get_mut(DIAGNOSTICS_SLOT_INDEX) {
        if NetNamespacePolicy::new(st.net_ns).allows_v1_rx_delivery() {
            if let Some(sock_id) = st.ingest_udp4_with_sock_id(dst_port, src_ip, src_port, payload)
            {
                return Some((DIAGNOSTICS_SLOT_INDEX, sock_id));
            }
        }
    }

    for (slot_idx, st) in sock_state_v1.iter_mut().enumerate() {
        if slot_idx == DIAGNOSTICS_SLOT_INDEX
            || !NetNamespacePolicy::new(st.net_ns).allows_v1_rx_delivery()
        {
            continue;
        }
        if let Some(sock_id) = st.ingest_udp4_with_sock_id(dst_port, src_ip, src_port, payload) {
            return Some((slot_idx, sock_id));
        }
    }

    None
}

fn ingest_udp6_v1_slots(
    sock_state_v1: &mut [Box<NetSockState>],
    dst_port: u16,
    src_ip: [u8; 16],
    src_port: u16,
    payload: &[u8],
) -> Option<(usize, u32)> {
    if let Some(st) = sock_state_v1.get_mut(DIAGNOSTICS_SLOT_INDEX) {
        if NetNamespacePolicy::new(st.net_ns).allows_v1_rx_delivery() {
            if let Some(sock_id) = st.ingest_udp6_with_sock_id(dst_port, src_ip, src_port, payload)
            {
                return Some((DIAGNOSTICS_SLOT_INDEX, sock_id));
            }
        }
    }

    for (slot_idx, st) in sock_state_v1.iter_mut().enumerate() {
        if slot_idx == DIAGNOSTICS_SLOT_INDEX
            || !NetNamespacePolicy::new(st.net_ns).allows_v1_rx_delivery()
        {
            continue;
        }
        if let Some(sock_id) = st.ingest_udp6_with_sock_id(dst_port, src_ip, src_port, payload) {
            return Some((slot_idx, sock_id));
        }
    }

    None
}

fn v1_ingress_delivery_wake_pid(
    sock_state_v1: &[Box<NetSockState>],
    delivered_slot_v1: Option<(usize, u32)>,
) -> Option<u32> {
    let (slot_idx, id) = delivered_slot_v1?;
    if sock_state_v1.get(slot_idx)?.direct_datagram(id).is_some() {
        return None;
    }
    if slot_idx == DIAGNOSTICS_SLOT_INDEX {
        return Some(DIAGNOSTICSOS_PID);
    }
    let st = sock_state_v1.get(slot_idx)?;
    if !NetNamespacePolicy::new(st.net_ns).allows_v1_rx_delivery() || st.client_pid == 0 {
        return None;
    }
    Some(st.client_pid)
}

fn trace_v1_ingress_delivery(
    delivered_slot_v1: Option<(usize, u32)>,
    wake_pid: Option<u32>,
    local_port: u16,
    src_port: u16,
    payload_len: usize,
    route: &str,
) {
    let Some((slot_idx, sock_id)) = delivered_slot_v1 else {
        return;
    };
    serial_println!(
        "[NET][sock] ingress_delivered(v1) slot={} wake_pid={} sock_id={} local_port={} src_port={} payload_len={} route={}",
        slot_idx,
        wake_pid.unwrap_or(0),
        sock_id,
        local_port,
        src_port,
        payload_len,
        route
    );
}

fn should_publish_v1_ingress_readiness_hint(
    delivered_slot_v1: Option<(usize, u32)>,
    wake_pid: Option<u32>,
) -> bool {
    matches!(delivered_slot_v1, Some((_, sock_id)) if sock_id != 0) && wake_pid.is_some()
}

fn validate_ethernet_frame_len_v1(len: usize) -> core::result::Result<(), QueueContractFailureV1> {
    if len < ETHERNET_HEADER_LEN {
        Err(QueueContractFailureV1::InvalidLength)
    } else {
        Ok(())
    }
}

impl VirtioNet {
    fn record_v1_ingress_delivery(
        &mut self,
        delivered_slot_v1: Option<(usize, u32)>,
        local_port: u16,
        src_port: u16,
        payload_len: usize,
        route: &str,
    ) {
        if delivered_slot_v1.is_none() {
            return;
        }
        let wake_pid =
            v1_ingress_delivery_wake_pid(self.sock_state_v1.as_slice(), delivered_slot_v1);
        trace_v1_ingress_delivery(
            delivered_slot_v1,
            wake_pid,
            local_port,
            src_port,
            payload_len,
            route,
        );
        self.publish_v1_ingress_readiness_hint(
            delivered_slot_v1,
            wake_pid,
            local_port,
            src_port,
            route,
        );
        if let Some(wake_pid) = wake_pid {
            self.wake_pid = wake_pid;
        }
    }

    fn publish_v1_ingress_readiness_hint(
        &mut self,
        delivered_slot_v1: Option<(usize, u32)>,
        wake_pid: Option<u32>,
        local_port: u16,
        remote_port: u16,
        route: &str,
    ) -> bool {
        if !should_publish_v1_ingress_readiness_hint(delivered_slot_v1, wake_pid) {
            return false;
        }
        let (slot_index, sock_id) = delivered_slot_v1.unwrap_or((usize::MAX, 0));
        let Some(ipc_idx) = self
            .sock_ipc_v1
            .iter()
            .position(|ipc| ipc.slot_index() == slot_index)
        else {
            serial_println!(
                "[NET][sock] ingress_readiness_hint(v1) slot={} wake_pid={} sock_id={} route={} ok=0 reason=slot_missing waitset_bits=0x{:x}",
                slot_index,
                wake_pid.unwrap_or(0),
                sock_id,
                route,
                abi::waitset::WAITSET_IPC_STOR
            );
            return false;
        };

        let ipc = &mut self.sock_ipc_v1[ipc_idx];
        match ipc.publish_rx_ready_sock_id(sock_id) {
            Ok(published_sock_id) => {
                let namespace_id = self
                    .sock_state_v1
                    .get(slot_index)
                    .map(|state| state.net_ns)
                    .unwrap_or(0);
                // Publish the level first, then signal the admitted reader.
                // A scheduler handoff by itself cannot wake a blocked epoll.
                if let Some(owner) = wake_pid
                    && ipc.response_owner_matches(owner, namespace_id) == Ok(true)
                    && let Ok(doorbell) = ipc.try_load_resp_doorbell()
                {
                    let _ = libos_common::eventtx::event_signal(&doorbell);
                }
                emit_network_rx_ready_waitset_readiness(
                    namespace_id,
                    slot_index,
                    published_sock_id,
                    local_port,
                    remote_port,
                    abi::net::NETWORK_WAITSET_READINESS_REASON_RX_READY_PUBLISHED,
                    abi::waitset::WAITSET_IPC_STOR,
                );
                serial_println!(
                    "[NET][sock] ingress_readiness_hint(v1) slot={} wake_pid={} sock_id={} route={} ok=1 reason=rx_ready_sock_id_published published_sock_id={} waitset_bits=0x{:x}",
                    slot_index,
                    wake_pid.unwrap_or(0),
                    sock_id,
                    route,
                    published_sock_id,
                    abi::waitset::WAITSET_IPC_STOR
                );
                true
            }
            Err(err) => {
                serial_println!(
                    "[NET][sock] ingress_readiness_hint(v1) slot={} wake_pid={} sock_id={} route={} ok=0 reason=publish_failed err={:?} waitset_bits=0x{:x}",
                    slot_index,
                    wake_pid.unwrap_or(0),
                    sock_id,
                    route,
                    err,
                    abi::waitset::WAITSET_IPC_STOR
                );
                false
            }
        }
    }
}

fn ipv4_transport_bounds(data: &[u8], ihl: usize, min_l4_len: usize) -> Option<(usize, usize)> {
    if ihl < 20 || data.len() < 18 {
        return None;
    }
    let ip_total_len = u16::from_be_bytes([data[16], data[17]]) as usize;
    if ip_total_len < ihl.saturating_add(min_l4_len) {
        return None;
    }
    let transport_base = 14usize.checked_add(ihl)?;
    let ip_packet_end = 14usize.checked_add(ip_total_len)?;
    if data.len() < ip_packet_end || transport_base.checked_add(min_l4_len)? > ip_packet_end {
        return None;
    }
    Some((transport_base, ip_packet_end))
}

fn ipv4_tcp_payload<'a>(data: &'a [u8], tcp_base: usize, ip_packet_end: usize) -> Option<&'a [u8]> {
    if tcp_base.checked_add(20)? > ip_packet_end {
        return None;
    }
    let data_offset = ((data.get(tcp_base + 12)? >> 4) as usize) * 4;
    if data_offset < 20 || tcp_base.checked_add(data_offset)? > ip_packet_end {
        return None;
    }
    data.get(tcp_base + data_offset..ip_packet_end)
}

impl VirtioNet {
    pub(super) unsafe fn handle_frame(
        &mut self,
        frame: *mut u8,
        len: usize,
        _phys: u64,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        validate_ethernet_frame_len_v1(len)?;
        unsafe {
            static RX_LOG: AtomicUsize = AtomicUsize::new(0);
            let sample = RX_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            let data = core::slice::from_raw_parts(frame, len);
            self.net_stats.note_rx(len);
            if sample < 8 || sample.is_power_of_two() {
                let ethertype = ((data[12] as u16) << 8) | data[13] as u16;
                serial_println!(
                    "[NET] rx frame len={} sample={} ethertype=0x{:04x} src={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} dst={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    len,
                    sample,
                    ethertype,
                    data[6],
                    data[7],
                    data[8],
                    data[9],
                    data[10],
                    data[11],
                    data[0],
                    data[1],
                    data[2],
                    data[3],
                    data[4],
                    data[5],
                );
            }
            if len < 42 {
                return Ok(());
            }
            let dst = MacAddr([data[0], data[1], data[2], data[3], data[4], data[5]]);
            let src = MacAddr([data[6], data[7], data[8], data[9], data[10], data[11]]);
            let ethertype = ((data[12] as u16) << 8) | data[13] as u16;
            match ethertype {
                0x0806 => self.handle_arp(src, dst, data),
                0x0800 => self.handle_ipv4(src, dst, data),
                0x86DD => self.handle_ipv6(src, dst, data),
                _ => {}
            }
        }
        Ok(())
    }
    fn handle_arp(&mut self, _src_mac: MacAddr, _dst_mac: MacAddr, data: &[u8]) {
        if data.len() < 42 {
            return;
        }
        let opcode = ((data[20] as u16) << 8) | data[21] as u16;
        let sender_mac = MacAddr([data[22], data[23], data[24], data[25], data[26], data[27]]);
        let sender_ip = Ipv4Addr([data[28], data[29], data[30], data[31]]);
        let target_ip = Ipv4Addr([data[38], data[39], data[40], data[41]]);
        serial_println!(
            "[NET][arp] op={} sender={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x} {}.{}.{}.{} -> target {}.{}.{}.{} (self {}.{}.{}.{})",
            opcode,
            sender_mac.0[0],
            sender_mac.0[1],
            sender_mac.0[2],
            sender_mac.0[3],
            sender_mac.0[4],
            sender_mac.0[5],
            sender_ip.0[0],
            sender_ip.0[1],
            sender_ip.0[2],
            sender_ip.0[3],
            target_ip.0[0],
            target_ip.0[1],
            target_ip.0[2],
            target_ip.0[3],
            self.ip.0[0],
            self.ip.0[1],
            self.ip.0[2],
            self.ip.0[3]
        );
        if sender_ip == self.gateway_ip && self.gateway_mac.is_none() {
            self.gateway_mac = Some(sender_mac);
            serial_println!(
                "[NET] arp cache gw={}.{}.{}.{} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                self.gateway_ip.0[0],
                self.gateway_ip.0[1],
                self.gateway_ip.0[2],
                self.gateway_ip.0[3],
                sender_mac.0[0],
                sender_mac.0[1],
                sender_mac.0[2],
                sender_mac.0[3],
                sender_mac.0[4],
                sender_mac.0[5]
            );
        }
        if let Some(dns_ip) = self.dns_server_ip() {
            if sender_ip == dns_ip && self.dns_server_mac.is_none() {
                self.dns_server_mac = Some(sender_mac);
                serial_println!(
                    "[NET] arp cache dns={}.{}.{}.{} mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    dns_ip.0[0],
                    dns_ip.0[1],
                    dns_ip.0[2],
                    dns_ip.0[3],
                    sender_mac.0[0],
                    sender_mac.0[1],
                    sender_mac.0[2],
                    sender_mac.0[3],
                    sender_mac.0[4],
                    sender_mac.0[5]
                );
            }
        }

        // ARP request: 自分宛なら reply
        if opcode == 1 && target_ip == self.ip {
            serial_println!(
                "[NET][arp] request for {}.{}.{}.{} from {}.{}.{}.{}",
                target_ip.0[0],
                target_ip.0[1],
                target_ip.0[2],
                target_ip.0[3],
                sender_ip.0[0],
                sender_ip.0[1],
                sender_ip.0[2],
                sender_ip.0[3]
            );
            let mut buf = [0u8; TX_HDR_LEN + 64];
            let payload = &mut buf[TX_HDR_LEN..];
            if let Some(wlen) = build_arp_reply(payload, self.mac, self.ip, sender_mac, sender_ip) {
                serial_println!(
                    "[NET] arp reply to {}.{}.{}.{}",
                    sender_ip.0[0],
                    sender_ip.0[1],
                    sender_ip.0[2],
                    sender_ip.0[3]
                );
                if let Err(error) = self.send_frame(&payload[..wlen], sender_mac) {
                    serial_println!("[NET][arp] reply tx err={:?}", error);
                }
            }
        }
    }
    fn handle_ipv4(&mut self, src_mac: MacAddr, _dst_mac: MacAddr, data: &[u8]) {
        if data.len() < 34 {
            return;
        }
        let proto = data[23];
        if proto != 17 && proto != 1 && proto != 6 {
            return;
        }
        let ihl = (data[14] & 0x0F) as usize * 4;
        let min_l4 = if proto == 6 { 20 } else { 8 };
        let Some((transport_base, ip_packet_end)) = ipv4_transport_bounds(data, ihl, min_l4) else {
            return;
        };
        let src_ip = Ipv4Addr([data[26], data[27], data[28], data[29]]);
        let dst_ip = Ipv4Addr([data[30], data[31], data[32], data[33]]);
        if src_ip == self.gateway_ip && self.gateway_mac.is_none() {
            self.gateway_mac = Some(src_mac);
            serial_println!(
                "[NET] arp cache gw={}.{}.{}.{} (via ipv4) mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                self.gateway_ip.0[0],
                self.gateway_ip.0[1],
                self.gateway_ip.0[2],
                self.gateway_ip.0[3],
                src_mac.0[0],
                src_mac.0[1],
                src_mac.0[2],
                src_mac.0[3],
                src_mac.0[4],
                src_mac.0[5]
            );
        }
        if let Some(dns_ip) = self.dns_server_ip() {
            if src_ip == dns_ip && self.dns_server_mac.is_none() {
                self.dns_server_mac = Some(src_mac);
                serial_println!(
                    "[NET] arp cache dns={}.{}.{}.{} (via ipv4) mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    dns_ip.0[0],
                    dns_ip.0[1],
                    dns_ip.0[2],
                    dns_ip.0[3],
                    src_mac.0[0],
                    src_mac.0[1],
                    src_mac.0[2],
                    src_mac.0[3],
                    src_mac.0[4],
                    src_mac.0[5]
                );
            }
        }

        if proto == 1 {
            // ICMP
            let icmp_base = transport_base;
            if data.len() < icmp_base + 8 {
                return;
            }
            let icmp_type = data[icmp_base];
            let icmp_code = data[icmp_base + 1];
            let ident = ((data[icmp_base + 4] as u16) << 8) | data[icmp_base + 5] as u16;
            let seq = ((data[icmp_base + 6] as u16) << 8) | data[icmp_base + 7] as u16;
            if icmp_type == 0 && icmp_code == 0 && ident == self.selftest_ping_id {
                if !self.selftest_ping_ok {
                    self.selftest_ping_ok = true;
                    serial_println!(
                        "[NET] ping ok {}.{}.{}.{} id={} seq={}",
                        src_ip.0[0],
                        src_ip.0[1],
                        src_ip.0[2],
                        src_ip.0[3],
                        ident,
                        seq
                    );
                } else if seq == self.selftest_ping_last_seq {
                    serial_println!(
                        "[NET][ping] reply {}.{}.{}.{} id={} seq={}",
                        src_ip.0[0],
                        src_ip.0[1],
                        src_ip.0[2],
                        src_ip.0[3],
                        ident,
                        seq
                    );
                }
            }
            return;
        }

        if proto == 6 {
            if dst_ip != self.ip {
                return;
            }
            let tcp_base = transport_base;
            let src_port = ((data[tcp_base] as u16) << 8) | data[tcp_base + 1] as u16;
            let dst_port = ((data[tcp_base + 2] as u16) << 8) | data[tcp_base + 3] as u16;
            let seq = u32::from_be_bytes([
                data[tcp_base + 4],
                data[tcp_base + 5],
                data[tcp_base + 6],
                data[tcp_base + 7],
            ]);
            let ack = u32::from_be_bytes([
                data[tcp_base + 8],
                data[tcp_base + 9],
                data[tcp_base + 10],
                data[tcp_base + 11],
            ]);
            let Some(payload) = ipv4_tcp_payload(data, tcp_base, ip_packet_end) else {
                return;
            };
            let flags = data[tcp_base + 13] as u16;
            let window = ((data[tcp_base + 14] as u16) << 8) | (data[tcp_base + 15] as u16);
            let delivered_slot_v1 = self
                .tcp_ingest(TcpIngestInput {
                    src_ip,
                    src_port,
                    dst_port,
                    seq,
                    ack,
                    flags,
                    window,
                    options: &data[tcp_base + 20..ip_packet_end - payload.len()],
                    payload,
                })
                .map(|ready| (ready.slot_index, ready.sock_id));
            self.record_v1_ingress_delivery(
                delivered_slot_v1,
                dst_port,
                src_port,
                payload.len(),
                "tcp4",
            );
            return;
        }

        let udp_base = transport_base;
        let src_port = ((data[udp_base] as u16) << 8) | data[udp_base + 1] as u16;
        let dst_port = ((data[udp_base + 2] as u16) << 8) | data[udp_base + 3] as u16;
        let udp_len = ((data[udp_base + 4] as u16) << 8) | data[udp_base + 5] as u16;
        serial_println!(
            "[NET][udp] {}.{}.{}.{}:{} -> {}.{}.{}.{}:{} len={}",
            src_ip.0[0],
            src_ip.0[1],
            src_ip.0[2],
            src_ip.0[3],
            src_port,
            dst_ip.0[0],
            dst_ip.0[1],
            dst_ip.0[2],
            dst_ip.0[3],
            dst_port,
            udp_len
        );
        if udp_len < 8 {
            return;
        }
        let payload_len = (udp_len as usize).saturating_sub(8);
        if udp_base + 8 + payload_len > ip_packet_end {
            return;
        }
        let payload = &data[udp_base + 8..udp_base + 8 + payload_len];
        let is_broadcast = dst_ip.0 == [255, 255, 255, 255];
        if !is_broadcast && dst_ip != self.ip {
            return;
        }
        if dst_port == DHCP_CLIENT_PORT {
            self.dhcp_ingest(src_ip, src_port, payload);
            return;
        }
        if src_port == DNS_DEFAULT_PORT || dst_port == DNS_DEFAULT_PORT {
            trace_dns_udp_payload_summary("udp4", src_port, dst_port, payload);
        }
        if dst_port == DNS_CLIENT_PORT {
            self.dns_ingest(src_ip, src_port, payload);
            return;
        }

        // socket IPC ingress (v0 + v1): store datagrams for bound ports (copy/truncate to 512B).
        let mut delivered = self
            .sock_state
            .ingest_udp4(dst_port, src_ip.0, src_port, payload);
        // The diagnostics v1 slot gets first claim only on ports it explicitly binds, so wake-up
        // follows endpoint ownership rather than any hardcoded service port.
        let delivered_slot_v1 = ingest_udp4_v1_slots(
            self.sock_state_v1.as_mut_slice(),
            dst_port,
            src_ip.0,
            src_port,
            payload,
        );
        if delivered_slot_v1.is_some() {
            delivered = true;
        } else if crate::connection::deliver_from_nic(
            dst_port,
            crate::connection::Source::V4(src_ip.0, src_port),
            payload,
        ) {
            // Stage B4-2b: a network connection's socket took it.
            delivered = true;
        }
        if delivered {
            let wake_pid =
                v1_ingress_delivery_wake_pid(self.sock_state_v1.as_slice(), delivered_slot_v1);
            trace_v1_ingress_delivery(
                delivered_slot_v1,
                wake_pid,
                dst_port,
                src_port,
                payload.len(),
                "udp4",
            );
            self.publish_v1_ingress_readiness_hint(
                delivered_slot_v1,
                wake_pid,
                dst_port,
                src_port,
                "udp4",
            );
            if let Some(wake_pid) = wake_pid {
                self.wake_pid = wake_pid;
            }
        }

        if !delivered
            && !cfg!(feature = "disable-udp-echo")
            && dst_port == UDP_ECHO_PORT
            && payload != b"status?"
        {
            serial_println!(
                "[NET][udp-echo] rx {}.{}.{}.{}:{} len={}",
                src_ip.0[0],
                src_ip.0[1],
                src_ip.0[2],
                src_ip.0[3],
                src_port,
                payload_len
            );
            let mut buf = [0u8; TX_HDR_LEN + 1500];
            let payload_buf = &mut buf[TX_HDR_LEN..];
            if let Some(wlen) = build_udp_datagram(UdpDatagramInput {
                out: payload_buf,
                src_mac: self.mac,
                dst_mac: src_mac,
                src_ip: self.ip,
                dst_ip: src_ip,
                src_port: dst_port,
                dst_port: src_port,
                payload,
                ttl: 64,
            }) {
                match self.send_frame(&payload_buf[..wlen], src_mac) {
                    Ok(_receipt) => {
                        if !self.selftest_udp_echo_ok {
                            self.selftest_udp_echo_ok = true;
                            serial_println!("[NET] udp echo ok");
                        }
                    }
                    Err(error) => {
                        serial_println!("[NET][udp-echo] response tx err={:?}", error);
                    }
                }
            }
        }

        if payload != b"status?" {
            return;
        }
        self.handle_status_request(src_mac, src_ip, dst_port, src_port);
    }

    fn handle_ipv6(&mut self, src_mac: MacAddr, _dst_mac: MacAddr, data: &[u8]) {
        const IPPROTO_ICMPV6_LOCAL: u8 = 58;
        if data.len() < 14 + 40 {
            return;
        }
        let ip_base = 14;
        let version = data[ip_base] >> 4;
        if version != 6 {
            return;
        }
        let payload_len = u16::from_be_bytes([data[ip_base + 4], data[ip_base + 5]]) as usize;
        let next_header = data[ip_base + 6];
        let _hop_limit = data[ip_base + 7];
        let mut src_ip = [0u8; 16];
        let mut dst_ip = [0u8; 16];
        src_ip.copy_from_slice(&data[ip_base + 8..ip_base + 24]);
        dst_ip.copy_from_slice(&data[ip_base + 24..ip_base + 40]);
        let src_ip = Ipv6Addr(src_ip);
        let dst_ip = Ipv6Addr(dst_ip);
        let payload_base = ip_base + 40;
        if payload_base + payload_len > data.len() {
            return;
        }
        let payload = &data[payload_base..payload_base + payload_len];
        if next_header == IPPROTO_ICMPV6_LOCAL && payload.len() >= 8 {
            let icmp_type = payload[0];
            match icmp_type {
                crate::proto::ipv6::ICMPV6_TYPE_RA => {
                    if let Some(info) = crate::proto::ipv6::parse_router_advert(payload) {
                        if info.has_prefix {
                            let mut addr = info.prefix.prefix.0;
                            let valid_lifetime = info.prefix.valid_lifetime;
                            let preferred_lifetime = info.prefix.preferred_lifetime;
                            if info.prefix.prefix_len == 64 {
                                addr[8..16].copy_from_slice(&self.ip6_ll.0[8..16]);
                                self.ip6 = Ipv6Addr(addr);
                                self.gateway_ip6 = src_ip;
                                self.ipv6_prefix = info.prefix.prefix;
                                self.ipv6_prefix_len = info.prefix.prefix_len;
                                let now = self.now_ticks();
                                self.nd_cache_update(src_ip, src_mac, now);
                                serial_println!(
                                    "[NET][ipv6] ra ok prefix_len={} valid={} pref={} gw=.. ip6[0..2]={:02x}:{:02x}",
                                    info.prefix.prefix_len,
                                    valid_lifetime,
                                    preferred_lifetime,
                                    self.ip6.0[0],
                                    self.ip6.0[1]
                                );
                            }
                        }
                        if info.dns_count > 0 {
                            self.dns6 = info.dns;
                            self.dns6_count = info.dns_count;
                            serial_println!(
                                "[NET][ipv6] rdnss count={} dns6[0..2]={:02x}:{:02x}",
                                info.dns_count,
                                self.dns6[0].0[0],
                                self.dns6[0].0[1]
                            );
                        }
                    }
                }
                crate::proto::ipv6::ICMPV6_TYPE_NS => {
                    if payload.len() < 24 {
                        return;
                    }
                    let mut target = [0u8; 16];
                    target.copy_from_slice(&payload[8..24]);
                    let target = Ipv6Addr(target);
                    if target == self.ip6 || target == self.ip6_ll {
                        let src_ip_use = if target == self.ip6 {
                            self.ip6
                        } else {
                            self.ip6_ll
                        };
                        let mut frame = [0u8; TX_HDR_LEN + 200];
                        let buf = &mut frame[TX_HDR_LEN..];
                        if let Some(wlen) = crate::proto::ipv6::build_icmpv6_na(
                            buf, self.mac, src_mac, src_ip_use, src_ip, target,
                        ) {
                            if let Err(error) = self.send_frame(&buf[..wlen], src_mac) {
                                serial_println!("[NET][nd] advertisement tx err={:?}", error);
                            }
                        }
                    }
                }
                crate::proto::ipv6::ICMPV6_TYPE_NA => {
                    let now = self.now_ticks();
                    self.nd_cache_update(src_ip, src_mac, now);
                }
                crate::proto::ipv6::ICMPV6_TYPE_DEST_UNREACH => {
                    if dst_ip == self.ip6 || dst_ip == self.ip6_ll {
                        self.tcp_icmp6_unreachable(payload);
                    }
                }
                _ => {}
            }
            return;
        }

        if next_header == 17 && payload.len() >= 8 {
            let src_port = u16::from_be_bytes([payload[0], payload[1]]);
            let dst_port = u16::from_be_bytes([payload[2], payload[3]]);
            let udp_len = u16::from_be_bytes([payload[4], payload[5]]) as usize;
            if udp_len < 8 || payload.len() < udp_len {
                return;
            }
            let udp_payload = &payload[8..udp_len];
            let accept =
                dst_ip == self.ip6 || dst_ip == self.ip6_ll || dst_ip.is_all_nodes_multicast();
            if !accept {
                return;
            }
            if dst_port == DNS_CLIENT_PORT {
                self.dns_ingest_v6(src_ip, src_port, udp_payload);
                return;
            }
            if src_port == DNS_DEFAULT_PORT || dst_port == DNS_DEFAULT_PORT {
                trace_dns_udp_payload_summary("udp6", src_port, dst_port, udp_payload);
            }
            let mut delivered =
                self.sock_state
                    .ingest_udp6(dst_port, src_ip.0, src_port, udp_payload);
            let delivered_slot_v1 = ingest_udp6_v1_slots(
                self.sock_state_v1.as_mut_slice(),
                dst_port,
                src_ip.0,
                src_port,
                udp_payload,
            );
            if delivered_slot_v1.is_some() {
                delivered = true;
            } else if crate::connection::deliver_from_nic(
                dst_port,
                crate::connection::Source::V6(src_ip.0, src_port),
                udp_payload,
            ) {
                // Stage B4-2b: a network connection's socket took it.
                delivered = true;
            }
            if delivered {
                let wake_pid =
                    v1_ingress_delivery_wake_pid(self.sock_state_v1.as_slice(), delivered_slot_v1);
                trace_v1_ingress_delivery(
                    delivered_slot_v1,
                    wake_pid,
                    dst_port,
                    src_port,
                    udp_payload.len(),
                    "udp6",
                );
                self.publish_v1_ingress_readiness_hint(
                    delivered_slot_v1,
                    wake_pid,
                    dst_port,
                    src_port,
                    "udp6",
                );
                if let Some(wake_pid) = wake_pid {
                    self.wake_pid = wake_pid;
                }
            }
            return;
        }

        if next_header == 6 && payload.len() >= 20 {
            let data_offset = (payload[12] >> 4) as usize * 4;
            if data_offset < 20 || payload.len() < data_offset {
                return;
            }
            let src_port = u16::from_be_bytes([payload[0], payload[1]]);
            let dst_port = u16::from_be_bytes([payload[2], payload[3]]);
            let seq = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
            let ack = u32::from_be_bytes([payload[8], payload[9], payload[10], payload[11]]);
            let flags = payload[13] as u16;
            let window = u16::from_be_bytes([payload[14], payload[15]]);
            let tcp_payload = &payload[data_offset..];
            let delivered_slot_v1 = self
                .tcp_ingest_v6(TcpIngestV6Input {
                    src_ip,
                    src_port,
                    dst_port,
                    seq,
                    ack,
                    flags,
                    window,
                    options: &payload[20..data_offset],
                    payload: tcp_payload,
                })
                .map(|ready| (ready.slot_index, ready.sock_id));
            self.record_v1_ingress_delivery(
                delivered_slot_v1,
                dst_port,
                src_port,
                tcp_payload.len(),
                "tcp6",
            );
        }
    }

    fn handle_status_request(
        &mut self,
        src_mac: MacAddr,
        src_ip: Ipv4Addr,
        dst_port: u16,
        src_port: u16,
    ) {
        const ERR_BUF_LEN: usize = 256;
        let now_ms = self.status_cache.now_ms();
        let mut err_buf = [0u8; ERR_BUF_LEN];

        let payload = match self.status_rate.allow(src_ip, now_ms) {
            Ok(()) => match self.status_cache.payload(now_ms) {
                Ok(payload) => payload,
                Err(err) => match write_error_response(&mut err_buf, err) {
                    Ok(len) => &err_buf[..len],
                    Err(_) => return,
                },
            },
            Err(err) => match write_error_response(&mut err_buf, err) {
                Ok(len) => &err_buf[..len],
                Err(_) => return,
            },
        };

        if payload.len() > STATUS_MAX_PAYLOAD {
            self.net_stats.note_drop();
            return;
        }

        let mut buf = [0u8; TX_HDR_LEN + 1500];
        let payload_buf = &mut buf[TX_HDR_LEN..];
        if let Some(wlen) = build_udp_status_reply(UdpStatusReplyInput {
            out: payload_buf,
            src_mac: self.mac,
            dst_mac: src_mac,
            src_ip: self.ip,
            dst_ip: src_ip,
            src_port: dst_port,
            dst_port: src_port,
            payload,
        }) {
            serial_println!(
                "[NET] udp status reply to {}.{}.{}.{}:{} len={}",
                src_ip.0[0],
                src_ip.0[1],
                src_ip.0[2],
                src_ip.0[3],
                src_port,
                wlen
            );
            if let Err(error) = self.send_frame(&payload_buf[..wlen], src_mac) {
                serial_println!("[NET] udp status reply tx err={:?}", error);
            }
        } else {
            self.net_stats.note_drop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::QueueContractFailureV1;
    use super::{
        DIAGNOSTICS_SLOT_INDEX, ingest_udp4_v1_slots, ipv4_tcp_payload, ipv4_transport_bounds,
        should_publish_v1_ingress_readiness_hint, v1_ingress_delivery_wake_pid,
        validate_ethernet_frame_len_v1,
    };
    use crate::net::socket::NetSockState;
    use alloc::{boxed::Box, vec::Vec};

    #[test]
    fn ethernet_header_is_rejected_before_any_indexable_parse() {
        assert_eq!(
            validate_ethernet_frame_len_v1(13),
            Err(QueueContractFailureV1::InvalidLength)
        );
        assert_eq!(validate_ethernet_frame_len_v1(14), Ok(()));
    }

    fn tcp_ipv4_frame_with_padding(tcp_payload: &[u8], padding_len: usize) -> Vec<u8> {
        let tcp_len = 20 + tcp_payload.len();
        let ip_total_len = 20 + tcp_len;
        let mut frame = vec![0u8; 14 + ip_total_len + padding_len];
        frame[12] = 0x08;
        frame[13] = 0x00;
        frame[14] = 0x45;
        frame[16..18].copy_from_slice(&(ip_total_len as u16).to_be_bytes());
        frame[23] = 6;
        frame[26..30].copy_from_slice(&[20, 27, 177, 113]);
        frame[30..34].copy_from_slice(&[10, 0, 2, 15]);
        let tcp_base = 34;
        frame[tcp_base..tcp_base + 2].copy_from_slice(&443u16.to_be_bytes());
        frame[tcp_base + 2..tcp_base + 4].copy_from_slice(&49152u16.to_be_bytes());
        frame[tcp_base + 12] = 5 << 4;
        frame[tcp_base + 13] = 0x10;
        frame[tcp_base + 14..tcp_base + 16].copy_from_slice(&1460u16.to_be_bytes());
        frame[tcp_base + 20..tcp_base + 20 + tcp_payload.len()].copy_from_slice(tcp_payload);
        frame
    }

    #[test]
    fn ipv4_tcp_payload_excludes_ethernet_padding_from_ack_only_segment() {
        let frame = tcp_ipv4_frame_with_padding(&[], 6);
        let (tcp_base, ip_packet_end) = ipv4_transport_bounds(&frame, 20, 20).expect("tcp bounds");

        let payload = ipv4_tcp_payload(&frame, tcp_base, ip_packet_end).expect("tcp payload");

        assert!(payload.is_empty());
        assert_eq!(ip_packet_end, 14 + 20 + 20);
        assert!(frame[ip_packet_end..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn ipv4_tcp_payload_preserves_tls_like_payload_without_padding() {
        let tls_record_prefix = [0x16, 0x03, 0x01, 0x00, 0x8a];
        let frame = tcp_ipv4_frame_with_padding(&tls_record_prefix, 11);
        let (tcp_base, ip_packet_end) = ipv4_transport_bounds(&frame, 20, 20).expect("tcp bounds");

        let payload = ipv4_tcp_payload(&frame, tcp_base, ip_packet_end).expect("tcp payload");

        assert_eq!(payload, tls_record_prefix);
        assert!(frame[ip_packet_end..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn diagnostics_slot_is_preferred_for_any_bound_udp_port() {
        let mut slots: Vec<Box<NetSockState>> = (0..=DIAGNOSTICS_SLOT_INDEX + 1)
            .map(|_| Box::new(NetSockState::new()))
            .collect();
        let diagnostics_port = 11002;

        slots[0].alloc_socket(diagnostics_port).expect("slot0 bind");
        let diagnostics_sock_id = slots[DIAGNOSTICS_SLOT_INDEX]
            .alloc_socket(diagnostics_port)
            .expect("diagnostics bind");

        let delivered = ingest_udp4_v1_slots(
            slots.as_mut_slice(),
            diagnostics_port,
            [10, 0, 2, 2],
            42970,
            b"import payload",
        );

        assert_eq!(
            delivered,
            Some((DIAGNOSTICS_SLOT_INDEX, diagnostics_sock_id))
        );
    }

    #[test]
    fn diagnostics_slot_non_root_namespace_does_not_intercept_ingress() {
        let mut slots: Vec<Box<NetSockState>> = (0..=DIAGNOSTICS_SLOT_INDEX + 1)
            .map(|_| Box::new(NetSockState::new()))
            .collect();
        let shared_port = 11003;

        let app_sock_id = slots[0].alloc_socket(shared_port).expect("slot0 bind");
        slots[DIAGNOSTICS_SLOT_INDEX].set_net_namespace(0x44);
        slots[DIAGNOSTICS_SLOT_INDEX]
            .alloc_socket(shared_port)
            .expect("diagnostics bind");

        let delivered = ingest_udp4_v1_slots(
            slots.as_mut_slice(),
            shared_port,
            [10, 0, 2, 2],
            42971,
            b"app payload",
        );

        assert_eq!(delivered, Some((0, app_sock_id)));
    }

    #[test]
    fn app_slot_udp4_ingress_wakes_bound_client_pid() {
        let mut slots: Vec<Box<NetSockState>> = (0..=DIAGNOSTICS_SLOT_INDEX + 1)
            .map(|_| Box::new(NetSockState::new()))
            .collect();
        let app_port = 49152;

        slots[0].set_client_identity(4103, 0);
        let sock_id = slots[0].alloc_socket(app_port).expect("app bind");

        let delivered = ingest_udp4_v1_slots(
            slots.as_mut_slice(),
            app_port,
            [10, 0, 2, 3],
            53,
            b"dns response",
        );

        assert_eq!(delivered, Some((0, sock_id)));
        assert_eq!(
            v1_ingress_delivery_wake_pid(slots.as_slice(), delivered),
            Some(4103)
        );
        let dat = slots[0]
            .slot_mut_by_sock_id(sock_id)
            .expect("app socket")
            .rxq
            .pop_front()
            .expect("queued udp response");
        assert_eq!(dat.src_ip, [10, 0, 2, 3]);
        assert_eq!(dat.src_port, 53);
    }

    #[test]
    fn v1_ingress_readiness_hint_requires_delivered_sock_id_and_wake_pid() {
        assert!(should_publish_v1_ingress_readiness_hint(
            Some((1, 7)),
            Some(4103)
        ));
        assert!(!should_publish_v1_ingress_readiness_hint(
            Some((1, 0)),
            Some(4103)
        ));
        assert!(!should_publish_v1_ingress_readiness_hint(None, Some(4103)));
        assert!(!should_publish_v1_ingress_readiness_hint(
            Some((1, 7)),
            None
        ));
        assert!(!should_publish_v1_ingress_readiness_hint(None, None));
    }

    #[test]
    fn quic_like_udp_prefix_is_dropped_until_an_explicit_socket_is_bound() {
        let mut slots: Vec<Box<NetSockState>> = (0..=DIAGNOSTICS_SLOT_INDEX + 1)
            .map(|_| Box::new(NetSockState::new()))
            .collect();
        let port = 12000;
        let payload = [0xc0, 0x00, 0x00, 0x00, 0x01, 0xaa];

        slots[0].set_client_identity(4105, 0);
        let unbound_delivery =
            ingest_udp4_v1_slots(slots.as_mut_slice(), port, [10, 0, 2, 2], 55000, &payload);
        assert_eq!(unbound_delivery, None);
        assert_eq!(
            v1_ingress_delivery_wake_pid(slots.as_slice(), unbound_delivery),
            None
        );
        assert!(!should_publish_v1_ingress_readiness_hint(
            unbound_delivery,
            None
        ));
        assert!(
            slots
                .iter_mut()
                .all(|state| state.slot_mut_by_sock_id(1).is_none())
        );

        let sock_id = slots[0].alloc_socket(port).expect("explicit bind");
        let bound_delivery =
            ingest_udp4_v1_slots(slots.as_mut_slice(), port, [10, 0, 2, 2], 55000, &payload);
        assert_eq!(bound_delivery, Some((0, sock_id)));
        assert_eq!(
            v1_ingress_delivery_wake_pid(slots.as_slice(), bound_delivery),
            Some(4105)
        );
        assert!(should_publish_v1_ingress_readiness_hint(
            bound_delivery,
            Some(4105)
        ));
        let datagram = slots[0]
            .slot_mut_by_sock_id(sock_id)
            .expect("bound socket")
            .rxq
            .pop_front()
            .expect("UDP payload");
        assert_eq!(&datagram.payload[..datagram.len as usize], payload);
    }
}
