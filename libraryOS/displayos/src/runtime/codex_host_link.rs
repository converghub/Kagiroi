//! Deliver the verified CLI's authorization address from its private PTY.
//! Only the dedicated image has this route. No argument or diagnostic contains it.
use alloc::{string::String, vec::Vec};
use kagiroi_compat_rt::net_socket as net;
use libos_common::Error;

#[derive(Default)]
pub(super) struct HostLink {
    bytes: Vec<u8>,
    sent: usize,
    socket: Option<u32>,
    ready: bool,
    done: bool,
}
impl HostLink {
    pub(super) fn offer(&mut self, url: String) {
        if self.done || !self.bytes.is_empty() || url.len() > 4096 {
            return;
        }
        self.bytes.extend_from_slice(b"DCL1");
        self.bytes
            .extend_from_slice(&(url.len() as u16).to_be_bytes());
        self.bytes.extend_from_slice(url.as_bytes());
    }

    pub(super) fn tick(&mut self) {
        if self.done || self.bytes.is_empty() {
            return;
        }
        if !self.ready {
            let Ok(ns) = kagiroi_compat_rt::exo_namespace_query(0) else {
                return;
            };
            let boot =
                libos_common::bootinfo::BOOTINFO_UVA as *const libos_common::bootinfo::BootInfo;
            if net::init_client_v1_from_bootinfo(
                boot,
                abi::net::NET_XCHAN_V1_SLOT_NETWORK,
                crate::DISPLAYOS_PID,
                ns.net.raw(),
            )
            .is_err()
            {
                return;
            }
            self.ready = true;
        }
        let sock = match self.socket {
            Some(sock) => sock,
            None => match net::tcp_open_v1([10, 0, 2, 100], 1457) {
                Ok(sock) => {
                    self.socket = Some(sock);
                    sock
                }
                Err(_) => return,
            },
        };
        if self.sent < self.bytes.len() {
            match net::tcp_send_some_v1(sock, &self.bytes[self.sent..]) {
                Ok(n) if n > 0 => self.sent += n,
                Err(Error::WouldBlock) => {}
                _ => {
                    self.done = true;
                    self.bytes.fill(0);
                }
            }
            return;
        }
        let mut confirmation = [0];
        match net::tcp_recv_v1(sock, &mut confirmation) {
            Ok(1) if confirmation[0] == 1 => {
                self.bytes.fill(0);
                self.done = true;
                let _ = net::tcp_close_v1(sock);
            }
            Err(Error::WouldBlock) => {}
            _ => {
                self.bytes.fill(0);
                self.done = true;
                let _ = net::tcp_close_v1(sock);
            }
        }
    }
}

#[derive(Default)]
pub(super) struct LoginStatus {
    line: Vec<u8>,
    discard: bool,
    pub(super) chatgpt: bool,
    pub(super) absent: bool,
}
impl LoginStatus {
    pub(super) fn observe(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if b == b'\n' {
                if !self.discard {
                    let line = self.line.strip_suffix(b"\r").unwrap_or(&self.line);
                    self.chatgpt |= line == b"Logged in using ChatGPT";
                    self.absent |= line == b"Not logged in";
                }
                self.line.fill(0);
                self.line.clear();
                self.discard = false;
            } else if self.line.len() < 40 && !self.discard {
                self.line.push(b);
            } else {
                self.line.fill(0);
                self.line.clear();
                self.discard = true;
            }
        }
    }
}
