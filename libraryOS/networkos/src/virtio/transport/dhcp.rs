use super::*;

impl VirtioNet {
    fn dhcp_backoff_ticks(retry: u8) -> u64 {
        let step = match retry {
            0 => 1,
            1 => 2,
            _ => 4,
        };
        (step as u64).saturating_mul(SCHED_HZ.max(1))
    }
    pub(super) fn dhcp_start(&mut self, now_ticks: u64) {
        self.dhcp.phase = DhcpPhase::Discovering;
        self.dhcp.xid = now_ticks as u32
            ^ u32::from_le_bytes([self.mac.0[0], self.mac.0[1], self.mac.0[2], self.mac.0[3]]);
        self.dhcp.retries = 0;
        self.dhcp.next_retry_ticks = now_ticks;
        self.dhcp.last_ticks = now_ticks;
        self.dhcp.t1_ticks = 0;
        self.dhcp.t2_ticks = 0;
        self.dhcp.lease_expiry_ticks = 0;
        self.dhcp.offer = DhcpOffer::default();
        self.gateway_mac = None;
        self.dns_server_mac = None;
        self.dns_pending_v1 = None;
        self.dns_last_arp = 0;
        serial_println!(
            "[NET][dhcp] start xid=0x{:08x} ticks={} ms={}",
            self.dhcp.xid,
            now_ticks,
            Self::ticks_to_ms(now_ticks)
        );
    }
    pub(super) fn dhcp_tick(&mut self, now_ticks: u64) {
        match self.dhcp.phase {
            DhcpPhase::Idle => {}
            DhcpPhase::Discovering => {
                if now_ticks < self.dhcp.next_retry_ticks {
                    return;
                }
                if self.dhcp.retries >= 5 {
                    self.dhcp.next_retry_ticks =
                        now_ticks.saturating_add(Self::dhcp_backoff_ticks(self.dhcp.retries));
                    return;
                }
                match self.send_dhcp_discover() {
                    Ok(_receipt) => {
                        serial_println!(
                            "[NET][dhcp] discover sent retry={} ticks={} ms={}",
                            self.dhcp.retries,
                            now_ticks,
                            Self::ticks_to_ms(now_ticks)
                        );
                        self.dhcp.retries = self.dhcp.retries.saturating_add(1);
                        self.dhcp.next_retry_ticks =
                            now_ticks.saturating_add(Self::dhcp_backoff_ticks(self.dhcp.retries));
                    }
                    Err(err) => {
                        serial_println!("[NET][dhcp] discover send err={:?}", err);
                    }
                }
            }
            DhcpPhase::Requesting | DhcpPhase::Renewing | DhcpPhase::Rebinding => {
                if now_ticks < self.dhcp.next_retry_ticks {
                    return;
                }
                if self.dhcp.retries >= 5 {
                    self.dhcp.next_retry_ticks =
                        now_ticks.saturating_add(Self::dhcp_backoff_ticks(self.dhcp.retries));
                    return;
                }
                let ciaddr = if self.dhcp.phase == DhcpPhase::Renewing {
                    self.ip
                } else {
                    Ipv4Addr([0, 0, 0, 0])
                };
                match self.send_dhcp_request(ciaddr) {
                    Ok(_receipt) => {
                        serial_println!(
                            "[NET][dhcp] request sent phase={:?} retry={} ticks={} ms={}",
                            self.dhcp.phase,
                            self.dhcp.retries,
                            now_ticks,
                            Self::ticks_to_ms(now_ticks)
                        );
                        self.dhcp.retries = self.dhcp.retries.saturating_add(1);
                        self.dhcp.next_retry_ticks =
                            now_ticks.saturating_add(Self::dhcp_backoff_ticks(self.dhcp.retries));
                    }
                    Err(err) => {
                        serial_println!("[NET][dhcp] request send err={:?}", err);
                    }
                }
            }
            DhcpPhase::Bound => {
                if self.dhcp.lease_expiry_ticks != 0 && now_ticks >= self.dhcp.lease_expiry_ticks {
                    serial_println!(
                        "[NET][dhcp] lease expired ticks={} ms={} -> restart",
                        now_ticks,
                        Self::ticks_to_ms(now_ticks)
                    );
                    self.dhcp_start(now_ticks);
                    return;
                }
                if self.dhcp.t1_ticks != 0 && now_ticks >= self.dhcp.t1_ticks {
                    self.dhcp.phase = DhcpPhase::Renewing;
                    self.dhcp.retries = 0;
                    self.dhcp.next_retry_ticks = now_ticks;
                    serial_println!(
                        "[NET][dhcp] renew start ticks={} ms={}",
                        now_ticks,
                        Self::ticks_to_ms(now_ticks)
                    );
                }
                if self.dhcp.t2_ticks != 0 && now_ticks >= self.dhcp.t2_ticks {
                    self.dhcp.phase = DhcpPhase::Rebinding;
                    self.dhcp.retries = 0;
                    self.dhcp.next_retry_ticks = now_ticks;
                    serial_println!(
                        "[NET][dhcp] rebind start ticks={} ms={}",
                        now_ticks,
                        Self::ticks_to_ms(now_ticks)
                    );
                }
            }
        }
    }
    fn dhcp_apply_bound(&mut self, offer: DhcpOffer, now_ticks: u64) {
        self.ip = offer.ip;
        self.gateway_ip = offer.router;
        self.net_cfg.ip = offer.ip.0;
        self.net_cfg.mask = offer.subnet.0;
        self.net_cfg.gw = offer.router.0;
        self.net_cfg.dns = [[0; 4]; abi::net::NET_CFG_DNS_MAX];
        self.net_cfg.dns_count = offer.dns_count;
        for idx in 0..(offer.dns_count as usize).min(abi::net::NET_CFG_DNS_MAX) {
            self.net_cfg.dns[idx] = offer.dns[idx].0;
        }
        self.net_cfg.lease_seconds = offer.lease_seconds;
        self.net_cfg.lease_start_ticks = now_ticks;
        let lease_ticks = (offer.lease_seconds as u64).saturating_mul(SCHED_HZ.max(1));
        self.net_cfg.lease_expiry_ticks = now_ticks.saturating_add(lease_ticks);
        self.dhcp.lease_expiry_ticks = self.net_cfg.lease_expiry_ticks;
        self.dhcp.t1_ticks = now_ticks.saturating_add(lease_ticks / 2);
        self.dhcp.t2_ticks = now_ticks.saturating_add(lease_ticks.saturating_mul(7) / 8);
        self.gateway_mac = None;
        self.dns_server_mac = None;
        self.dns_pending_v1 = None;
        self.selftest_last_arp = 0;
        self.dns_last_arp = 0;
        self.selftest_ping_ok = false;
        self.selftest_ping_attempts = 0;
        self.selftest_ping_sent_at = 0;
        self.selftest_ping_last_seq = 0;
        serial_println!(
            "[NET][dhcp] bound ip={}.{}.{}.{} gw={}.{}.{}.{} dns={}.{}.{}.{} lease_s={} ticks={} ms={}",
            self.net_cfg.ip[0],
            self.net_cfg.ip[1],
            self.net_cfg.ip[2],
            self.net_cfg.ip[3],
            self.net_cfg.gw[0],
            self.net_cfg.gw[1],
            self.net_cfg.gw[2],
            self.net_cfg.gw[3],
            self.net_cfg.dns[0][0],
            self.net_cfg.dns[0][1],
            self.net_cfg.dns[0][2],
            self.net_cfg.dns[0][3],
            offer.lease_seconds,
            now_ticks,
            Self::ticks_to_ms(now_ticks)
        );
    }
    fn build_dhcp_packet(
        &self,
        out: &mut [u8],
        msg_type: u8,
        xid: u32,
        requested_ip: Option<Ipv4Addr>,
        server_id: Option<Ipv4Addr>,
        ciaddr: Ipv4Addr,
    ) -> Option<usize> {
        if out.len() < 240 {
            return None;
        }
        let mut idx = 0usize;
        out[idx] = 1; // op: BOOTREQUEST
        idx += 1;
        out[idx] = 1; // htype: Ethernet
        idx += 1;
        out[idx] = 6; // hlen
        idx += 1;
        out[idx] = 0; // hops
        idx += 1;
        write_be32(&mut out[idx..idx + 4], xid);
        idx += 4;
        write_be16(&mut out[idx..idx + 2], 0); // secs
        idx += 2;
        write_be16(&mut out[idx..idx + 2], 0x8000); // flags (broadcast)
        idx += 2;
        out[idx..idx + 4].copy_from_slice(&ciaddr.0);
        idx += 4;
        out[idx..idx + 4].fill(0); // yiaddr
        idx += 4;
        out[idx..idx + 4].fill(0); // siaddr
        idx += 4;
        out[idx..idx + 4].fill(0); // giaddr
        idx += 4;
        // chaddr (16)
        out[idx..idx + 6].copy_from_slice(&self.mac.0);
        out[idx + 6..idx + 16].fill(0);
        idx += 16;
        // sname (64) + file (128)
        out[idx..idx + 64].fill(0);
        idx += 64;
        out[idx..idx + 128].fill(0);
        idx += 128;
        // magic cookie
        out[idx..idx + 4].copy_from_slice(&[0x63, 0x82, 0x53, 0x63]);
        idx += 4;

        let push_opt = |code: u8, data: &[u8], buf: &mut [u8], cursor: &mut usize| {
            if *cursor + 2 + data.len() > buf.len() {
                return false;
            }
            buf[*cursor] = code;
            buf[*cursor + 1] = data.len() as u8;
            *cursor += 2;
            buf[*cursor..*cursor + data.len()].copy_from_slice(data);
            *cursor += data.len();
            true
        };

        if !push_opt(53, &[msg_type], out, &mut idx) {
            return None;
        }
        // client identifier (type 1 + mac)
        let mut client_id = [0u8; 7];
        client_id[0] = 1;
        client_id[1..].copy_from_slice(&self.mac.0);
        if !push_opt(61, &client_id, out, &mut idx) {
            return None;
        }
        if let Some(ip) = requested_ip {
            if !push_opt(50, &ip.0, out, &mut idx) {
                return None;
            }
        }
        if let Some(server) = server_id {
            if !push_opt(54, &server.0, out, &mut idx) {
                return None;
            }
        }
        let params = [1u8, 3u8, 6u8, 51u8];
        if !push_opt(55, &params, out, &mut idx) {
            return None;
        }
        if idx + 1 > out.len() {
            return None;
        }
        out[idx] = 255;
        idx += 1;
        Some(idx)
    }
    fn send_dhcp_discover(&mut self) -> TxPublicationResultV1 {
        let mut buf = [0u8; 512];
        let len = self
            .build_dhcp_packet(
                &mut buf,
                1,
                self.dhcp.xid,
                None,
                None,
                Ipv4Addr([0, 0, 0, 0]),
            )
            .ok_or(Error::IOError)?;
        let mut frame = [0u8; TX_HDR_LEN + 600];
        let payload = &mut frame[TX_HDR_LEN..];
        let Some(wlen) = build_udp_datagram(UdpDatagramInput {
            out: payload,
            src_mac: self.mac,
            dst_mac: MacAddr::BROADCAST,
            src_ip: Ipv4Addr([0, 0, 0, 0]),
            dst_ip: Ipv4Addr([255, 255, 255, 255]),
            src_port: DHCP_CLIENT_PORT,
            dst_port: DHCP_SERVER_PORT,
            payload: &buf[..len],
            ttl: 64,
        }) else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload[..wlen], MacAddr::BROADCAST)
    }
    fn send_dhcp_request(&mut self, ciaddr: Ipv4Addr) -> TxPublicationResultV1 {
        let mut buf = [0u8; 512];
        let requested_ip = if self.dhcp.offer.ip.0 != [0; 4] {
            Some(self.dhcp.offer.ip)
        } else {
            None
        };
        let server_id = if self.dhcp.offer.server_id.0 != [0; 4] {
            Some(self.dhcp.offer.server_id)
        } else {
            None
        };
        let len = self
            .build_dhcp_packet(&mut buf, 3, self.dhcp.xid, requested_ip, server_id, ciaddr)
            .ok_or(Error::IOError)?;
        let mut frame = [0u8; TX_HDR_LEN + 600];
        let payload = &mut frame[TX_HDR_LEN..];
        let dst_ip = if self.dhcp.phase == DhcpPhase::Renewing {
            self.dhcp.offer.server_id
        } else {
            Ipv4Addr([255, 255, 255, 255])
        };
        let dst_mac = if dst_ip.0 == [255, 255, 255, 255] {
            MacAddr::BROADCAST
        } else {
            self.gateway_mac.unwrap_or(MacAddr::BROADCAST)
        };
        let Some(wlen) = build_udp_datagram(UdpDatagramInput {
            out: payload,
            src_mac: self.mac,
            dst_mac,
            src_ip: ciaddr,
            dst_ip,
            src_port: DHCP_CLIENT_PORT,
            dst_port: DHCP_SERVER_PORT,
            payload: &buf[..len],
            ttl: 64,
        }) else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload[..wlen], dst_mac)
    }
    pub(super) fn dhcp_ingest(&mut self, src_ip: Ipv4Addr, src_port: u16, payload: &[u8]) {
        if src_port != DHCP_SERVER_PORT {
            return;
        }
        if payload.len() < 240 {
            return;
        }
        if payload[0] != 2 {
            return;
        }
        let xid = u32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
        if xid != self.dhcp.xid {
            return;
        }
        if payload[236..240] != [0x63, 0x82, 0x53, 0x63] {
            return;
        }
        let yiaddr = Ipv4Addr([payload[16], payload[17], payload[18], payload[19]]);
        let mut offer = DhcpOffer {
            ip: yiaddr,
            server_id: src_ip,
            subnet: DEFAULT_NETMASK,
            router: DEFAULT_GATEWAY_IP,
            dns: [DEFAULT_DNS_IP, Ipv4Addr([0; 4])],
            dns_count: 1,
            lease_seconds: 3600,
        };
        let mut msg_type = 0u8;
        let mut idx = 240usize;
        while idx + 1 < payload.len() {
            let code = payload[idx];
            if code == 255 {
                break;
            }
            if code == 0 {
                idx += 1;
                continue;
            }
            let len = payload[idx + 1] as usize;
            idx += 2;
            if idx + len > payload.len() {
                break;
            }
            let data = &payload[idx..idx + len];
            match code {
                53 if len >= 1 => msg_type = data[0],
                1 if len >= 4 => offer.subnet = Ipv4Addr([data[0], data[1], data[2], data[3]]),
                3 if len >= 4 => offer.router = Ipv4Addr([data[0], data[1], data[2], data[3]]),
                6 if len >= 4 => {
                    offer.dns[0] = Ipv4Addr([data[0], data[1], data[2], data[3]]);
                    offer.dns_count = 1;
                    if len >= 8 {
                        offer.dns[1] = Ipv4Addr([data[4], data[5], data[6], data[7]]);
                        offer.dns_count = 2;
                    }
                }
                51 if len >= 4 => {
                    offer.lease_seconds = u32::from_be_bytes([data[0], data[1], data[2], data[3]]);
                }
                54 if len >= 4 => {
                    offer.server_id = Ipv4Addr([data[0], data[1], data[2], data[3]]);
                }
                _ => {}
            }
            idx += len;
        }
        let now_ticks = self.now_ticks();
        match msg_type {
            2 => {
                if matches!(self.dhcp.phase, DhcpPhase::Discovering) {
                    self.dhcp.offer = offer;
                    self.dhcp.phase = DhcpPhase::Requesting;
                    self.dhcp.retries = 0;
                    self.dhcp.next_retry_ticks = now_ticks;
                    serial_println!(
                        "[NET][dhcp] offer ip={}.{}.{}.{} server={}.{}.{}.{}",
                        offer.ip.0[0],
                        offer.ip.0[1],
                        offer.ip.0[2],
                        offer.ip.0[3],
                        offer.server_id.0[0],
                        offer.server_id.0[1],
                        offer.server_id.0[2],
                        offer.server_id.0[3]
                    );
                }
            }
            5 => {
                if matches!(
                    self.dhcp.phase,
                    DhcpPhase::Requesting | DhcpPhase::Renewing | DhcpPhase::Rebinding
                ) {
                    self.dhcp.offer = offer;
                    self.dhcp.phase = DhcpPhase::Bound;
                    self.dhcp.retries = 0;
                    self.dhcp.next_retry_ticks = 0;
                    self.dhcp_apply_bound(offer, now_ticks);
                }
            }
            6 => {
                serial_println!(
                    "[NET][dhcp] nak ip={}.{}.{}.{}",
                    yiaddr.0[0],
                    yiaddr.0[1],
                    yiaddr.0[2],
                    yiaddr.0[3]
                );
                self.dhcp_start(now_ticks);
            }
            _ => {}
        }
    }
}
