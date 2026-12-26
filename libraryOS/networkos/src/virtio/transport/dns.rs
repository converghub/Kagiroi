use super::*;

#[derive(Clone, Copy, Debug)]
enum DnsServerAddr {
    V4(Ipv4Addr),
    V6(Ipv6Addr),
}

const DNS_SERVER_MAX: usize = abi::net::NET_CFG_DNS_MAX * 2;

impl VirtioNet {
    pub(super) fn dns_start(&mut self, now_ticks: u64, name: &[u8], qtype: u16) -> Result<()> {
        if name.is_empty() || name.len() > self.dns.name_buf.len() {
            return Err(Error::InvalidArgument);
        }
        if let Some((rtype, ip4, ip6, ttl)) = self.dns_cache_lookup(now_ticks, name, qtype) {
            self.dns.result_ip = ip4;
            self.dns.result_ip6 = ip6;
            self.dns.ttl = ttl;
            self.dns.phase = DnsPhase::Done;
            self.dns.name_len = name.len();
            self.dns.name_buf[..name.len()].copy_from_slice(name);
            self.dns.query_type = rtype;
            return Ok(());
        }
        self.dns.phase = DnsPhase::Querying;
        self.dns.txn_id = (now_ticks as u16).wrapping_add(0x1234);
        self.dns.retries = 0;
        self.dns.next_retry_ticks = now_ticks;
        self.dns.name_len = name.len();
        self.dns.name_buf[..name.len()].copy_from_slice(name);
        self.dns.query_type = qtype;
        self.dns.server_index = 0;
        self.dns.server_count = 0;
        self.dns.cname_depth = 0;
        self.dns.server_is_v6 = false;
        self.dns.server_ip6 = Ipv6Addr::UNSPECIFIED;
        self.dns_select_server()?;
        self.dns.result_ip = Ipv4Addr([0; 4]);
        self.dns.result_ip6 = Ipv6Addr::UNSPECIFIED;
        self.dns.ttl = 0;
        Ok(())
    }
    fn dns_fold_ascii(b: u8) -> u8 {
        if b.is_ascii_uppercase() { b + 32 } else { b }
    }
    fn dns_name_eq(a: &[u8], b: &[u8]) -> bool {
        if a.len() != b.len() {
            return false;
        }
        for (lhs, rhs) in a.iter().zip(b.iter()) {
            if Self::dns_fold_ascii(*lhs) != Self::dns_fold_ascii(*rhs) {
                return false;
            }
        }
        true
    }
    fn dns_cache_lookup(
        &mut self,
        now_ticks: u64,
        name: &[u8],
        qtype: u16,
    ) -> Option<(u16, Ipv4Addr, Ipv6Addr, u32)> {
        for entry in self.dns.cache.iter_mut() {
            if entry.name_len == 0 {
                continue;
            }
            if now_ticks >= entry.expiry_ticks {
                entry.name_len = 0;
                continue;
            }
            if entry.record_type == qtype
                && Self::dns_name_eq(&entry.name_buf[..entry.name_len], name)
            {
                return Some((entry.record_type, entry.ip, entry.ip6, entry.ttl));
            }
        }
        None
    }
    fn dns_cache_store(
        &mut self,
        now_ticks: u64,
        name: &[u8],
        record_type: u16,
        ip: Ipv4Addr,
        ip6: Ipv6Addr,
        ttl: u32,
    ) {
        if name.is_empty() || name.len() > self.dns.name_buf.len() {
            return;
        }
        let ttl = ttl.clamp(DNS_TTL_MIN, DNS_TTL_MAX);
        let expiry_ticks = now_ticks.saturating_add(ttl as u64 * SCHED_HZ.max(1));
        let slot = self.dns.cache_cursor % self.dns.cache.len().max(1);
        self.dns.cache_cursor = self.dns.cache_cursor.wrapping_add(1);
        let entry = &mut self.dns.cache[slot];
        entry.name_len = name.len();
        entry.name_buf[..name.len()].copy_from_slice(name);
        entry.record_type = record_type;
        entry.ip = ip;
        entry.ip6 = ip6;
        entry.ttl = ttl;
        entry.expiry_ticks = expiry_ticks;
    }
    fn dns_select_server(&mut self) -> Result<()> {
        let mut servers = [DnsServerAddr::V4(Ipv4Addr([0; 4])); DNS_SERVER_MAX];
        let count = self.dns_build_server_list(&mut servers);
        if count == 0 {
            return Err(Error::NotFound);
        }
        self.dns.server_count = count as u8;
        if (self.dns.server_index as usize) >= count {
            self.dns.server_index = 0;
        }
        let idx = self.dns.server_index as usize;
        self.dns.server_port = if self.dns_override.active && self.dns_override.port != 0 {
            self.dns_override.port
        } else {
            DNS_DEFAULT_PORT
        };
        match servers[idx] {
            DnsServerAddr::V4(ip) => {
                self.dns.server_ip = ip;
                self.dns.server_ip6 = Ipv6Addr::UNSPECIFIED;
                self.dns.server_is_v6 = false;
            }
            DnsServerAddr::V6(ip6) => {
                self.dns.server_ip = Ipv4Addr([0; 4]);
                self.dns.server_ip6 = ip6;
                self.dns.server_is_v6 = true;
            }
        }
        Ok(())
    }
    fn dns_build_server_list(&self, out: &mut [DnsServerAddr; DNS_SERVER_MAX]) -> usize {
        let mut count = 0usize;
        if self.dns_override.active && self.dns_override.ip.0 != [0; 4] {
            out[0] = DnsServerAddr::V4(self.dns_override.ip);
            return 1;
        }
        if !self.ip6.is_unspecified() && self.dns6_count > 0 {
            let max = self.dns6_count.min(self.dns6.len() as u8) as usize;
            for i in 0..max {
                let ip6 = self.dns6[i];
                if ip6.is_unspecified() {
                    continue;
                }
                if count >= out.len() {
                    break;
                }
                out[count] = DnsServerAddr::V6(ip6);
                count = count.saturating_add(1);
            }
        }
        let count_v4 = self.net_cfg.dns_count.min(abi::net::NET_CFG_DNS_MAX as u8) as usize;
        for i in 0..count_v4 {
            if count >= out.len() {
                break;
            }
            let ip = Ipv4Addr(self.net_cfg.dns[i]);
            if ip.0 == [0; 4] {
                continue;
            }
            out[count] = DnsServerAddr::V4(ip);
            count = count.saturating_add(1);
        }
        count
    }
    fn dns_decode_name(payload: &[u8], start: usize, out: &mut [u8]) -> Option<(usize, usize)> {
        let mut out_len = 0usize;
        let mut idx = start;
        let mut cur = start;
        let mut jumped = false;
        let mut jumps = 0u8;
        loop {
            if cur >= payload.len() {
                return None;
            }
            let len = payload[cur];
            if len & 0xC0 == 0xC0 {
                if cur + 1 >= payload.len() {
                    return None;
                }
                let offset = (((len & 0x3F) as usize) << 8) | payload[cur + 1] as usize;
                if !jumped {
                    idx = cur + 2;
                    jumped = true;
                }
                cur = offset;
                jumps = jumps.saturating_add(1);
                if jumps > 4 {
                    return None;
                }
                continue;
            }
            if len == 0 {
                if !jumped {
                    idx = cur + 1;
                }
                break;
            }
            let label_len = len as usize;
            cur = cur.saturating_add(1);
            if cur + label_len > payload.len() {
                return None;
            }
            if out_len > 0 {
                if out_len >= out.len() {
                    return None;
                }
                out[out_len] = b'.';
                out_len = out_len.saturating_add(1);
            }
            if out_len + label_len > out.len() {
                return None;
            }
            out[out_len..out_len + label_len].copy_from_slice(&payload[cur..cur + label_len]);
            out_len = out_len.saturating_add(label_len);
            cur = cur.saturating_add(label_len);
        }
        Some((idx, out_len))
    }
    fn dns_name_for_log(&self) -> alloc::string::String {
        let name = &self.dns.name_buf[..self.dns.name_len];
        let mut out = alloc::string::String::new();
        for &b in name.iter().take(64) {
            let ch = if b.is_ascii_alphanumeric() || b == b'.' || b == b'-' {
                b as char
            } else {
                '?'
            };
            out.push(ch);
        }
        out
    }
    pub(super) fn dns_tick(&mut self, now_ticks: u64) {
        if !matches!(self.dns.phase, DnsPhase::Querying) {
            return;
        }
        if now_ticks < self.dns.next_retry_ticks {
            return;
        }
        let Some(dst_mac) = self.resolve_dns_mac(now_ticks) else {
            return;
        };
        if self.dns.retries >= 3 {
            self.dns.phase = DnsPhase::Failed;
            serial_println!(
                "[NET][dns] timeout name={} retries={} ticks={} ms={}",
                self.dns_name_for_log(),
                self.dns.retries,
                now_ticks,
                Self::ticks_to_ms(now_ticks)
            );
            return;
        }
        let before_send = self.dns;
        if !self.dns_override.active && self.dns.server_count > 1 && self.dns.retries > 0 {
            self.dns.server_index =
                ((self.dns.server_index as usize + 1) % self.dns.server_count as usize) as u8;
            if let Err(err) = self.dns_select_server() {
                self.dns.phase = DnsPhase::Failed;
                serial_println!(
                    "[NET][dns] server select failed name={} err={:?}",
                    self.dns_name_for_log(),
                    err
                );
                return;
            }
        }
        match self.send_dns_query(dst_mac) {
            Ok(_receipt) => {
                self.dns.retries = self.dns.retries.saturating_add(1);
                self.dns.next_retry_ticks = now_ticks.saturating_add(SCHED_HZ.max(1));
            }
            Err(err) => {
                self.dns = before_send;
                serial_println!("[NET][dns] send err={:?}", err);
            }
        }
    }
    fn send_dns_query(&mut self, dst_mac: MacAddr) -> TxPublicationResultV1 {
        let mut buf = [0u8; 512];
        if buf.len() < 12 {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        }
        let name = &self.dns.name_buf[..self.dns.name_len];
        let mut idx = 0usize;
        write_be16(&mut buf[idx..idx + 2], self.dns.txn_id);
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 0x0100); // recursion desired
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 1);
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 0);
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 0);
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 0);
        idx += 2;
        let mut label_start = 0usize;
        while label_start < name.len() {
            let mut label_end = label_start;
            while label_end < name.len() && name[label_end] != b'.' {
                label_end += 1;
            }
            let label_len = label_end - label_start;
            if label_len == 0 || label_len > 63 || idx + 1 + label_len >= buf.len() {
                return Err(TxPublicationErrorV1::Rejected(Error::InvalidArgument));
            }
            buf[idx] = label_len as u8;
            idx += 1;
            buf[idx..idx + label_len].copy_from_slice(&name[label_start..label_end]);
            idx += label_len;
            label_start = label_end + 1;
        }
        if idx >= buf.len() {
            return Err(TxPublicationErrorV1::Rejected(Error::InvalidArgument));
        }
        buf[idx] = 0;
        idx += 1;
        if idx + 4 > buf.len() {
            return Err(TxPublicationErrorV1::Rejected(Error::InvalidArgument));
        }
        let qtype = if self.dns.query_type == 0 {
            1
        } else {
            self.dns.query_type
        };
        write_be16(&mut buf[idx..idx + 2], qtype);
        idx += 2;
        write_be16(&mut buf[idx..idx + 2], 1);
        idx += 2;
        let mut frame = [0u8; TX_HDR_LEN + 600];
        let payload = &mut frame[TX_HDR_LEN..];
        let wlen = if self.dns.server_is_v6 {
            if self.ip6.is_unspecified() || self.dns.server_ip6.is_unspecified() {
                return Err(TxPublicationErrorV1::Rejected(Error::InvalidArgument));
            }
            build_udp_datagram_v6(UdpDatagramV6Input {
                out: payload,
                src_mac: self.mac,
                dst_mac,
                src_ip: self.ip6,
                dst_ip: self.dns.server_ip6,
                src_port: DNS_CLIENT_PORT,
                dst_port: self.dns.server_port,
                payload: &buf[..idx],
                hop_limit: 64,
            })
        } else {
            build_udp_datagram(UdpDatagramInput {
                out: payload,
                src_mac: self.mac,
                dst_mac,
                src_ip: self.ip,
                dst_ip: self.dns.server_ip,
                src_port: DNS_CLIENT_PORT,
                dst_port: self.dns.server_port,
                payload: &buf[..idx],
                ttl: 64,
            })
        };
        let Some(wlen) = wlen else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload[..wlen], dst_mac)
    }
    pub(super) fn dns_ingest(&mut self, src_ip: Ipv4Addr, src_port: u16, payload: &[u8]) {
        if !matches!(self.dns.phase, DnsPhase::Querying) {
            return;
        }
        if self.dns.server_is_v6 {
            return;
        }
        if src_ip != self.dns.server_ip || src_port != self.dns.server_port {
            return;
        }
        self.dns_ingest_common(src_port, payload);
    }
    pub(super) fn dns_ingest_v6(&mut self, src_ip: Ipv6Addr, src_port: u16, payload: &[u8]) {
        if !matches!(self.dns.phase, DnsPhase::Querying) {
            return;
        }
        if !self.dns.server_is_v6 {
            return;
        }
        if src_ip != self.dns.server_ip6 || src_port != self.dns.server_port {
            return;
        }
        self.dns_ingest_common(src_port, payload);
    }
    fn dns_ingest_common(&mut self, src_port: u16, payload: &[u8]) {
        if src_port != self.dns.server_port {
            return;
        }
        if payload.len() < 12 {
            return;
        }
        let now_ticks = self.now_ticks();
        let txn_id = u16::from_be_bytes([payload[0], payload[1]]);
        if txn_id != self.dns.txn_id {
            return;
        }
        let flags = u16::from_be_bytes([payload[2], payload[3]]);
        let rcode = (flags & 0x000F) as u8;
        if rcode != 0 {
            self.dns.phase = DnsPhase::Failed;
            serial_println!(
                "[NET][dns] rcode={} name={}",
                rcode,
                self.dns_name_for_log()
            );
            return;
        }
        let qdcount = u16::from_be_bytes([payload[4], payload[5]]) as usize;
        let ancount = u16::from_be_bytes([payload[6], payload[7]]) as usize;
        if qdcount == 0 || ancount == 0 {
            self.dns.phase = DnsPhase::Failed;
            return;
        }
        let mut idx = 12usize;
        let mut name_buf = [0u8; 256];
        let mut cname_buf = [0u8; 256];
        let mut query_name_buf = [0u8; 256];
        let query_name_len = self.dns.name_len;
        if query_name_len == 0 || query_name_len > query_name_buf.len() {
            return;
        }
        query_name_buf[..query_name_len].copy_from_slice(&self.dns.name_buf[..query_name_len]);
        for _ in 0..qdcount {
            let Some((next_idx, _)) = Self::dns_decode_name(payload, idx, &mut name_buf) else {
                return;
            };
            idx = next_idx;
            if idx + 4 > payload.len() {
                return;
            }
            idx += 4; // qtype + qclass
        }
        for _ in 0..ancount {
            let Some((next_idx, name_len)) = Self::dns_decode_name(payload, idx, &mut name_buf)
            else {
                return;
            };
            idx = next_idx;
            if idx + 10 > payload.len() {
                return;
            }
            let typ = u16::from_be_bytes([payload[idx], payload[idx + 1]]);
            let class = u16::from_be_bytes([payload[idx + 2], payload[idx + 3]]);
            let ttl = u32::from_be_bytes([
                payload[idx + 4],
                payload[idx + 5],
                payload[idx + 6],
                payload[idx + 7],
            ]);
            let rdlen = u16::from_be_bytes([payload[idx + 8], payload[idx + 9]]) as usize;
            idx += 10;
            if idx + rdlen > payload.len() {
                return;
            }
            let rr_name = &name_buf[..name_len];
            let query_name = &query_name_buf[..query_name_len];
            if typ == DNS_QTYPE_A
                && class == 1
                && rdlen >= 4
                && Self::dns_name_eq(rr_name, query_name)
                && self.dns.query_type == DNS_QTYPE_A
            {
                self.dns.result_ip = Ipv4Addr([
                    payload[idx],
                    payload[idx + 1],
                    payload[idx + 2],
                    payload[idx + 3],
                ]);
                let ttl = ttl.clamp(DNS_TTL_MIN, DNS_TTL_MAX);
                self.dns.ttl = ttl;
                self.dns.phase = DnsPhase::Done;
                self.dns_cache_store(
                    now_ticks,
                    query_name,
                    DNS_QTYPE_A,
                    self.dns.result_ip,
                    Ipv6Addr::UNSPECIFIED,
                    ttl,
                );
                serial_println!(
                    "[NET][dns] ok name={} ip={}.{}.{}.{} ttl={}",
                    self.dns_name_for_log(),
                    self.dns.result_ip.0[0],
                    self.dns.result_ip.0[1],
                    self.dns.result_ip.0[2],
                    self.dns.result_ip.0[3],
                    ttl
                );
                return;
            }
            if typ == DNS_QTYPE_AAAA
                && class == 1
                && rdlen >= 16
                && Self::dns_name_eq(rr_name, query_name)
                && self.dns.query_type == DNS_QTYPE_AAAA
            {
                let mut ip6 = [0u8; 16];
                ip6.copy_from_slice(&payload[idx..idx + 16]);
                self.dns.result_ip6 = Ipv6Addr(ip6);
                let ttl = ttl.clamp(DNS_TTL_MIN, DNS_TTL_MAX);
                self.dns.ttl = ttl;
                self.dns.phase = DnsPhase::Done;
                self.dns_cache_store(
                    now_ticks,
                    query_name,
                    DNS_QTYPE_AAAA,
                    Ipv4Addr([0; 4]),
                    self.dns.result_ip6,
                    ttl,
                );
                serial_println!(
                    "[NET][dns] ok6 name={} ttl={}",
                    self.dns_name_for_log(),
                    ttl
                );
                return;
            }
            if typ == 5 && class == 1 && Self::dns_name_eq(rr_name, query_name) {
                let Some((_ignored, cname_len)) =
                    Self::dns_decode_name(payload, idx, &mut cname_buf)
                else {
                    return;
                };
                if self.dns.cname_depth >= DNS_MAX_CNAME_DEPTH {
                    self.dns.phase = DnsPhase::Failed;
                    serial_println!(
                        "[NET][dns] cname depth exceeded name={} depth={}",
                        self.dns_name_for_log(),
                        self.dns.cname_depth
                    );
                    return;
                }
                self.dns.cname_depth = self.dns.cname_depth.saturating_add(1);
                self.dns.name_len = cname_len;
                self.dns.name_buf[..cname_len].copy_from_slice(&cname_buf[..cname_len]);
                self.dns.txn_id =
                    (now_ticks as u16).wrapping_add(0x1234 + self.dns.cname_depth as u16);
                self.dns.retries = 0;
                self.dns.next_retry_ticks = now_ticks;
                if let Err(err) = self.dns_select_server() {
                    self.dns.phase = DnsPhase::Failed;
                    serial_println!(
                        "[NET][dns] cname select err={:?} name={}",
                        err,
                        self.dns_name_for_log()
                    );
                    return;
                }
                if let Some(dst_mac) = self.resolve_dns_mac(now_ticks) {
                    match self.send_dns_query(dst_mac) {
                        Ok(_receipt) => {
                            self.dns.retries = 1;
                            self.dns.next_retry_ticks = now_ticks.saturating_add(SCHED_HZ.max(1));
                        }
                        Err(err) => {
                            serial_println!(
                                "[NET][dns] cname query send err={:?} name={}",
                                err,
                                self.dns_name_for_log()
                            );
                        }
                    }
                }
                serial_println!(
                    "[NET][dns] cname next name={} depth={}",
                    self.dns_name_for_log(),
                    self.dns.cname_depth
                );
                return;
            }
            idx += rdlen;
        }
    }
}
