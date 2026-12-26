use super::*;

impl VirtioNet {
    pub(super) fn send_icmp_echo_request(
        &mut self,
        dst_mac: MacAddr,
        dst_ip: Ipv4Addr,
        ident: u16,
        seq: u16,
    ) -> TxPublicationResultV1 {
        let mut buf = [0u8; NET_BUF_STRIDE];
        let payload = b"kagiroi-ping";
        let len = build_icmp_echo_request(IcmpEchoRequestInput {
            out: &mut buf,
            src_mac: self.mac,
            dst_mac,
            src_ip: self.ip,
            dst_ip,
            ident,
            seq,
            payload,
            ttl: 64,
        })
        .ok_or(Error::IOError)?;
        self.tx_send(&buf[..len])
    }
    pub(super) fn send_arp_broadcast(&mut self) -> TxPublicationResultV1 {
        let mut buf = [0u8; NET_BUF_STRIDE];
        let len = build_arp_request(&mut buf, self.mac, self.ip, self.gateway_ip)
            .ok_or(Error::IOError)?;
        self.tx_send(&buf[..len])
    }
    pub(super) fn send_frame(&mut self, frame: &[u8], _dst_mac: MacAddr) -> TxPublicationResultV1 {
        self.tx_send(frame)
    }
    /// slirp hostfwd を開くための最小 UDP ノックを送る
    pub(super) fn send_udp_probe(&mut self) -> TxPublicationResultV1 {
        let mut buf = [0u8; TX_HDR_LEN + 256];
        let payload = b"probe";
        let len = build_udp_status_reply(UdpStatusReplyInput {
            out: &mut buf[TX_HDR_LEN..],
            src_mac: self.mac,
            dst_mac: MacAddr::BROADCAST,
            src_ip: self.ip,
            dst_ip: self.gateway_ip,
            src_port: 10000,
            dst_port: 10000,
            payload,
        })
        .or_else(|| {
            // fallback: generic builder with TTL=64
            build_udp_datagram(UdpDatagramInput {
                out: &mut buf[TX_HDR_LEN..],
                src_mac: self.mac,
                dst_mac: MacAddr::BROADCAST,
                src_ip: self.ip,
                dst_ip: self.gateway_ip,
                src_port: 10000,
                dst_port: 10000,
                payload,
                ttl: 64,
            })
        })
        .ok_or(Error::IOError)?;
        self.tx_send(&buf[TX_HDR_LEN..TX_HDR_LEN + len])
    }

    /// 指定ポート宛に UDP ノックを送って hostfwd 経路を開く（best-effort）。
    pub(super) fn send_udp_probe_port(&mut self, port: u16) -> TxPublicationResultV1 {
        let mut buf = [0u8; TX_HDR_LEN + 256];
        let payload = b"probe";
        let dst_mac = self.gateway_mac.unwrap_or(MacAddr::BROADCAST);
        let len = build_udp_datagram(UdpDatagramInput {
            out: &mut buf[TX_HDR_LEN..],
            src_mac: self.mac,
            dst_mac,
            src_ip: self.ip,
            dst_ip: self.gateway_ip,
            src_port: port,
            dst_port: port,
            payload,
            ttl: 64,
        })
        .ok_or(Error::IOError)?;
        self.tx_send(&buf[TX_HDR_LEN..TX_HDR_LEN + len])
    }
    pub(super) fn send_arp_probe(&mut self, target_ip: Ipv4Addr) -> TxPublicationResultV1 {
        let mut buf = [0u8; TX_HDR_LEN + 64];
        let payload = &mut buf[TX_HDR_LEN..];
        if let Some(wlen) = build_arp_request(payload, self.mac, self.ip, target_ip) {
            serial_println!(
                "[NET] arp probe target {}.{}.{}.{}",
                target_ip.0[0],
                target_ip.0[1],
                target_ip.0[2],
                target_ip.0[3]
            );
            self.send_frame(&payload[..wlen], MacAddr::BROADCAST)
        } else {
            serial_println!("[NET] arp probe build failed");
            Err(TxPublicationErrorV1::Rejected(Error::IOError))
        }
    }
}
