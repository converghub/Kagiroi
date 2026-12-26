//! A dedicated VM's reverse connections are internal to NetworkOS. Guest
//! Linux sees only its original loopback listener and its accepted sockets.
use super::*;

pub(super) const GATEWAY: Ipv4Addr = Ipv4Addr([10, 0, 2, 100]);
pub(super) const PORTS: [u16; 2] = [1455, 1456];
const HELLO: &[u8; 4] = b"DCB1";
const AGAIN: i32 = -(abi::errno::EAGAIN as i32);

#[derive(Default)]
pub(super) struct Session {
    // Once this exact listener is closed a replacement cannot adopt this VM's tunnel.
    pub(super) listener: Option<(LocalClient, u32)>,
    flows: [Flow; 2],
}

#[derive(Clone, Copy, Default)]
enum Flow {
    #[default]
    Open,
    Attach {
        wire: u32,
        received: usize,
    },
    Stream {
        wire: u32,
        local: u32,
    },
    Closing {
        wire: u32,
        since: u64,
    },
    Retry {
        after: u64,
    },
}

impl VirtioNet {
    pub(super) fn poll_host_callback(&mut self, now: u64) -> bool {
        let Some((owner, listener)) = self.callback.listener else {
            return false;
        };
        let live = self
            .sock_ipc_v1
            .iter()
            .position(|s| s.slot_index() == abi::net::NET_XCHAN_V1_SLOT_USER_APP)
            .and_then(|i| self.sock_state_v1.get(i))
            .is_some_and(|s| s.client_pid == owner.pid && s.net_ns == owner.namespace)
            && self.local_tcp.exact_listener(owner, listener, 1455);
        // No RPC accepts PID zero as its owner. This one end belongs to the
        // trusted relay and never shares the CLI's socket handles.
        let relay = LocalClient {
            pid: 0,
            namespace: owner.namespace,
            connection: 0,
        };
        let mut progress = false;
        for (i, port) in PORTS.iter().copied().enumerate() {
            let state = self.callback.flows[i];
            let next = match state {
                Flow::Open if live => {
                    let (status, wire) = self.tcp_open_request(
                        TcpOwner::Callback,
                        abi::net::stream::SocketStreams::Rpc,
                        i as u64 + 1,
                        0,
                        GATEWAY,
                        port,
                    );
                    if status == 0 {
                        progress = true;
                        Flow::Attach { wire, received: 0 }
                    } else if status == AGAIN {
                        Flow::Open
                    } else {
                        Flow::Retry {
                            after: now.saturating_add(250),
                        }
                    }
                }
                Flow::Open => {
                    if let Some(idx) = self.tcp_slots.iter().position(|s| {
                        s.in_use && s.owner == TcpOwner::Callback && s.conn.remote_port == port
                    }) {
                        self.tcp_reset_slot(idx);
                    }
                    Flow::Open
                }
                Flow::Retry { after } if now >= after => Flow::Open,
                Flow::Attach { wire, .. } if !live => Flow::Closing { wire, since: now },
                Flow::Attach { wire, received } => {
                    let mut part = [0; 4];
                    match self.tcp_recv_request(
                        TcpOwner::Callback,
                        wire,
                        &mut part[..4 - received],
                        false,
                    ) {
                        Ok(n) if n > 0 && part[..n] == HELLO[received..received + n] => {
                            progress = true;
                            if received + n < 4 {
                                Flow::Attach {
                                    wire,
                                    received: received + n,
                                }
                            } else {
                                match self.local_tcp.connect(relay, 1455) {
                                    Ok((local, _, peer, id)) if peer == owner && id == listener => {
                                        self.notify_local_reader(peer, id);
                                        Flow::Stream { wire, local }
                                    }
                                    Ok((local, _, _, _)) => {
                                        let _ = self.local_tcp.close(relay, local);
                                        Flow::Closing { wire, since: now }
                                    }
                                    Err(_) => Flow::Closing { wire, since: now },
                                }
                            }
                        }
                        Err(AGAIN) => state,
                        _ => Flow::Closing { wire, since: now },
                    }
                }
                Flow::Stream { wire, local } => match self.pump_callback(relay, wire, local) {
                    Ok(work) => {
                        progress |= work;
                        state
                    }
                    Err(()) => {
                        let peer = self.local_tcp.peer(relay, local);
                        let _ = self.local_tcp.close(relay, local);
                        if let Some((peer, id)) = peer {
                            self.notify_local_reader(peer, id);
                        }
                        Flow::Closing { wire, since: now }
                    }
                },
                Flow::Closing { wire, since } => {
                    let index = self.tcp_slots.iter().position(|s| {
                        s.in_use && s.owner == TcpOwner::Callback && s.sock_id == wire
                    });
                    match index {
                        None => Flow::Retry {
                            after: now.saturating_add(10),
                        },
                        Some(idx)
                            if self.tcp_slots[idx].conn.phase == TcpPhase::Closed
                                || now.saturating_sub(since) > 30_000 =>
                        {
                            self.tcp_reset_slot(idx);
                            Flow::Retry {
                                after: now.saturating_add(10),
                            }
                        }
                        Some(idx) => {
                            let c = &self.tcp_slots[idx].conn;
                            if !c.send_inflight
                                && !c.fin_sent
                                && matches!(c.phase, TcpPhase::Established | TcpPhase::CloseWait)
                            {
                                let _ = self.tcp_close_request(TcpOwner::Callback, wire);
                            }
                            state
                        }
                    }
                }
                other => other,
            };
            self.callback.flows[i] = next;
        }
        progress
    }

    fn pump_callback(
        &mut self,
        relay: LocalClient,
        wire: u32,
        local: u32,
    ) -> core::result::Result<bool, ()> {
        let mut data = [0u8; 1024];
        let mut progress = false;
        // Peek until the opposite socket actually accepts bytes, including
        // partial writes. The application streams are never parsed or logged.
        match self.tcp_recv_request(TcpOwner::Callback, wire, &mut data, true) {
            Ok(0) => return Err(()),
            Ok(n) => match self.local_tcp.write(relay, local, &data[..n]) {
                Ok((used, peer, id)) => {
                    if self.tcp_recv_request(TcpOwner::Callback, wire, &mut data[..used], false)
                        != Ok(used)
                    {
                        return Err(());
                    }
                    self.notify_local_reader(peer, id);
                    progress = used != 0;
                }
                Err(AGAIN) => {}
                Err(_) => return Err(()),
            },
            Err(AGAIN) => {}
            Err(_) => return Err(()),
        }
        match self.local_tcp.receive(relay, local, &mut data, true) {
            Ok(0) => return Err(()),
            Ok(n) => match self.tcp_send_request(TcpOwner::Callback, wire, &data[..n]) {
                Ok(used) => {
                    let used = usize::from(used);
                    if self
                        .local_tcp
                        .receive(relay, local, &mut data[..used], false)
                        != Ok(used)
                    {
                        return Err(());
                    }
                    progress |= used != 0;
                }
                Err(AGAIN) => {}
                Err(_) => return Err(()),
            },
            Err(AGAIN) => {}
            Err(_) => return Err(()),
        }
        Ok(progress)
    }
}
