//! IPv4 loopback streams. A listening port belongs to a network namespace,
//! while each socket belongs to its admitted client. No packets leave the VM.
use abi::errno;
use alloc::collections::{BTreeMap, VecDeque};

const MAX_SOCKETS: usize = 4 * abi::net::NET_SOCK_STATE_MAX_SOCKETS;
const RECEIVE_BYTES: usize = 4 * abi::net::NET_SOCK_MAX_PAYLOAD;
const FIRST_EPHEMERAL: u16 = 49152;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Client {
    pub pid: u32,
    pub namespace: u32,
    /// The Kernel's network connection that owns the socket (stage B4-2d),
    /// zero for a v1 slot's client.
    pub connection: u64,
}

enum State {
    Bound,
    Listening {
        backlog: usize,
        pending: VecDeque<u32>,
    },
    Stream {
        peer: Option<u32>,
        remote_port: u16,
        data: VecDeque<u8>,
        read_closed: bool,
        write_closed: bool,
        peer_fin: bool,
        peer_reset: bool,
    },
}

struct Socket {
    #[cfg(any(test, feature = "resident-images"))]
    consumed: [u64; 2],
    /// The bytes or connections that ever arrived (wrapping).
    arrived: u32,
    owner: Client,
    port: u16,
    owns_port: bool,
    state: State,
}

pub(crate) struct LocalTcp {
    sockets: BTreeMap<u32, Socket>,
    next_id: u32,
    next_port: u16,
}

type Result<T> = core::result::Result<T, i32>;

impl LocalTcp {
    pub(crate) const fn new() -> Self {
        Self {
            sockets: BTreeMap::new(),
            next_id: abi::net::NET_SOCK_LOCAL_TCP_BASE,
            next_port: FIRST_EPHEMERAL,
        }
    }

    fn socket(&self, owner: Client, id: u32) -> Result<&Socket> {
        self.sockets
            .get(&id)
            .filter(|s| s.owner == owner)
            .ok_or(-(errno::EBADF as i32))
    }

    fn socket_mut(&mut self, owner: Client, id: u32) -> Result<&mut Socket> {
        self.sockets
            .get_mut(&id)
            .filter(|s| s.owner == owner)
            .ok_or(-(errno::EBADF as i32))
    }

    fn unused_port(&self, namespace: u32, port: u16) -> bool {
        !self
            .sockets
            .values()
            .any(|s| s.owner.namespace == namespace && s.owns_port && s.port == port)
    }

    fn available_port(&mut self, namespace: u32, port: u16) -> Result<u16> {
        if port != 0 {
            return if self.unused_port(namespace, port) {
                Ok(port)
            } else {
                Err(-(errno::EADDRINUSE as i32))
            };
        }
        for _ in FIRST_EPHEMERAL..=u16::MAX {
            let candidate = self.next_port;
            self.next_port = candidate.checked_add(1).unwrap_or(FIRST_EPHEMERAL);
            if self.unused_port(namespace, candidate) {
                return Ok(candidate);
            }
        }
        Err(-(errno::EADDRINUSE as i32))
    }

    fn allocate(&mut self, count: u32) -> Result<u32> {
        if self.sockets.len() + count as usize > MAX_SOCKETS {
            return Err(-(errno::ENOBUFS as i32));
        }
        let first = self.next_id;
        self.next_id = first
            .checked_add(count)
            .filter(|n| *n < 0x8000_0000)
            .ok_or(-(errno::ENOBUFS as i32))?;
        Ok(first)
    }

    fn check_quota(&self, owner: Client, count: usize) -> Result<()> {
        if self.sockets.values().filter(|s| s.owner == owner).count() + count
            > abi::net::NET_SOCK_STATE_MAX_SOCKETS
        {
            return Err(-(errno::ENOBUFS as i32));
        }
        Ok(())
    }

    pub(crate) fn release_client(&mut self, owner: Client) {
        while let Some(id) = self
            .sockets
            .iter()
            .find_map(|(id, s)| (s.owner == owner).then_some(*id))
        {
            let _ = self.close(owner, id);
        }
    }

    #[cfg(feature = "codex-host-callback")]
    pub(crate) fn exact_listener(&self, owner: Client, id: u32, port: u16) -> bool {
        self.socket(owner, id).is_ok_and(|socket| {
            socket.port == port && matches!(socket.state, State::Listening { .. })
        })
    }

    pub(crate) fn has_listener(&self, namespace: u32, port: u16) -> bool {
        self.sockets.values().any(|s| {
            s.owner.namespace == namespace
                && s.port == port
                && matches!(s.state, State::Listening { .. })
        })
    }

    pub(crate) fn peer(&self, owner: Client, id: u32) -> Option<(Client, u32)> {
        let State::Stream {
            peer: Some(peer), ..
        } = self.socket(owner, id).ok()?.state
        else {
            return None;
        };
        Some((self.sockets.get(&peer)?.owner, peer))
    }

    pub(crate) fn owns(&self, owner: Client, id: u32) -> bool {
        self.socket(owner, id).is_ok()
    }

    pub(crate) fn ready(&self, owner: Client, id: u32) -> bool {
        self.socket(owner, id).is_ok_and(|s| match &s.state {
            State::Listening { pending, .. } => !pending.is_empty(),
            State::Stream {
                peer,
                data,
                peer_fin,
                read_closed,
                ..
            } => peer.is_none() || *peer_fin || *read_closed || !data.is_empty(),
            State::Bound => false,
        })
    }

    /// A socket's readiness as Linux poll reports it
    /// (`abi::compat_connection::LEVEL_*_V1`) and a word that changes with
    /// every arrival and every change of its ends (stage B4-2d). It counts
    /// what arrived, not what waits: as many bytes may have been read and
    /// have come since the last look. The client is not told of its own
    /// reads. That the peer reads changes the word too: who waits for an
    /// answer is awake when it comes, a fifth sooner for a small one.
    pub(crate) fn levels(&self, owner: Client, id: u32) -> Option<(u32, u64)> {
        use abi::compat_connection::{
            LEVEL_ERR_V1, LEVEL_HUP_V1, LEVEL_IN_V1, LEVEL_OUT_V1, LEVEL_RDHUP_V1,
        };
        let socket = self.socket(owner, id).ok()?;
        Some(match &socket.state {
            State::Bound => (0, 1),
            State::Listening { pending, .. } => (
                if pending.is_empty() { 0 } else { LEVEL_IN_V1 },
                2 | u64::from(socket.arrived) << 8,
            ),
            State::Stream {
                peer,
                data,
                read_closed,
                write_closed,
                peer_fin,
                peer_reset,
                ..
            } => {
                let room =
                    peer.and_then(|peer| self.sockets.get(&peer)).map(|remote| {
                        match &remote.state {
                            State::Stream { data, .. } => RECEIVE_BYTES - data.len(),
                            _ => 0,
                        }
                    });
                let ended = peer.is_none() || *peer_fin || *peer_reset || *read_closed;
                let mut levels = 0;
                if !data.is_empty() || ended {
                    levels |= LEVEL_IN_V1;
                }
                if ended {
                    levels |= LEVEL_RDHUP_V1;
                }
                if *write_closed || room.is_none_or(|room| room != 0) {
                    levels |= LEVEL_OUT_V1;
                }
                if *peer_reset {
                    levels |= LEVEL_ERR_V1 | LEVEL_HUP_V1;
                } else if ended && (*write_closed || peer.is_none()) {
                    levels |= LEVEL_HUP_V1;
                }
                let flags = u64::from(*read_closed)
                    | u64::from(*write_closed) << 1
                    | u64::from(*peer_fin) << 2
                    | u64::from(*peer_reset) << 3
                    | u64::from(peer.is_none()) << 4;
                let room = room.unwrap_or(0) as u64;
                (
                    levels,
                    3 | flags << 2 | room << 8 | u64::from(socket.arrived) << 32,
                )
            }
        })
    }

    /// The ids of `owner`'s sockets (stage B4-2d).
    pub(crate) fn sockets_of(&self, owner: Client, mut each: impl FnMut(u32)) {
        for (&id, socket) in &self.sockets {
            if socket.owner == owner {
                each(id);
            }
        }
    }

    pub(crate) fn bind(&mut self, owner: Client, requested: u16) -> Result<(u32, u16)> {
        self.check_quota(owner, 1)?;
        let port = self.available_port(owner.namespace, requested)?;
        let id = self.allocate(1)?;
        self.sockets.insert(
            id,
            Socket {
                #[cfg(any(test, feature = "resident-images"))]
                consumed: [0; 2],
                arrived: 0,
                owner,
                port,
                owns_port: true,
                state: State::Bound,
            },
        );
        Ok((id, port))
    }

    pub(crate) fn listen(&mut self, owner: Client, id: u32, backlog: usize) -> Result<()> {
        let backlog = backlog.clamp(1, MAX_SOCKETS);
        let sock = self.socket_mut(owner, id)?;
        match &mut sock.state {
            State::Bound => {
                sock.state = State::Listening {
                    backlog,
                    pending: VecDeque::new(),
                }
            }
            State::Listening {
                backlog: current, ..
            } => *current = backlog,
            _ => return Err(-(errno::EINVAL as i32)),
        }
        Ok(())
    }

    pub(crate) fn connect(&mut self, client: Client, port: u16) -> Result<(u32, u16, Client, u32)> {
        let (&listener, listening) = self
            .sockets
            .iter()
            .find(|(_, s)| {
                s.owner.namespace == client.namespace
                    && s.port == port
                    && matches!(s.state, State::Listening { .. })
            })
            .ok_or(-(errno::ECONNREFUSED as i32))?;
        let server = listening.owner;
        if let State::Listening { backlog, pending } = &listening.state
            && pending.len() >= *backlog
        {
            return Err(-(errno::EAGAIN as i32));
        }
        self.check_quota(client, if client == server { 2 } else { 1 })?;
        self.check_quota(server, 1)?;
        let local_port = self.available_port(client.namespace, 0)?;
        let outgoing = self.allocate(2)?;
        let incoming = outgoing + 1;
        self.sockets.insert(
            outgoing,
            Socket {
                #[cfg(any(test, feature = "resident-images"))]
                consumed: [0; 2],
                arrived: 0,
                owner: client,
                port: local_port,
                owns_port: true,
                state: State::Stream {
                    peer: Some(incoming),
                    remote_port: port,
                    data: VecDeque::new(),
                    read_closed: false,
                    write_closed: false,
                    peer_fin: false,
                    peer_reset: false,
                },
            },
        );
        self.sockets.insert(
            incoming,
            Socket {
                #[cfg(any(test, feature = "resident-images"))]
                consumed: [0; 2],
                arrived: 0,
                owner: server,
                port,
                owns_port: false,
                state: State::Stream {
                    peer: Some(outgoing),
                    remote_port: local_port,
                    data: VecDeque::new(),
                    read_closed: false,
                    write_closed: false,
                    peer_fin: false,
                    peer_reset: false,
                },
            },
        );
        let listening = self.socket_mut(server, listener)?;
        if let State::Listening { pending, .. } = &mut listening.state {
            pending.push_back(incoming);
            listening.arrived = listening.arrived.wrapping_add(1);
        }
        Ok((outgoing, local_port, server, listener))
    }

    /// Inspect the head before offering pages. A rejected allocation leaves
    /// the same connection queued for the next accept.
    pub(crate) fn next_accept(&self, owner: Client, id: u32) -> Result<u32> {
        let State::Listening { pending, .. } = &self.socket(owner, id)?.state else {
            return Err(-(errno::EINVAL as i32));
        };
        pending.front().copied().ok_or(-(errno::EAGAIN as i32))
    }

    pub(crate) fn cancel_connect(&mut self, owner: Client, id: u32, server: Client, listener: u32) {
        if let Some((_, child)) = self.peer(owner, id) {
            if let Ok(Socket {
                state: State::Listening { pending, .. },
                ..
            }) = self.socket_mut(server, listener)
            {
                pending.retain(|&queued| queued != child);
            }
            let _ = self.close(server, child);
        }
        let _ = self.close(owner, id);
    }

    pub(crate) fn shutdown_write(&mut self, owner: Client, id: u32) -> Result<()> {
        let State::Stream {
            write_closed, peer, ..
        } = &mut self.socket_mut(owner, id)?.state
        else {
            return Err(-(errno::ENOTCONN as i32));
        };
        *write_closed = true;
        if let Some(Socket {
            state: State::Stream { peer_fin, .. },
            ..
        }) = peer.and_then(|id| self.sockets.get_mut(&id))
        {
            *peer_fin = true;
        }
        Ok(())
    }

    pub(crate) fn shutdown_read(&mut self, owner: Client, id: u32) -> Result<()> {
        let State::Stream { read_closed, .. } = &mut self.socket_mut(owner, id)?.state else {
            return Err(-(errno::ENOTCONN as i32));
        };
        *read_closed = true;
        Ok(())
    }

    /// Deliver the committed prefix first. A reset supersedes a prior FIN
    /// and is reported once through the endpoint that owns this queue.
    pub(crate) fn take_reset(&mut self, owner: Client, id: u32) -> bool {
        let Ok(Socket {
            state: State::Stream {
                data, peer_reset, ..
            },
            ..
        }) = self.socket_mut(owner, id)
        else {
            return false;
        };
        data.is_empty() && core::mem::take(peer_reset)
    }

    pub(crate) fn abort(&mut self, owner: Client, id: u32) -> Result<()> {
        if let Some((peer, other)) = self.peer(owner, id)
            && let State::Stream { peer_reset, .. } = &mut self.socket_mut(peer, other)?.state
        {
            *peer_reset = true;
        }
        self.close(owner, id)
    }

    pub(crate) fn end_of_input(&self, owner: Client, id: u32) -> bool {
        matches!(self.socket(owner, id).map(|s| &s.state), Ok(State::Stream { peer, peer_fin, read_closed, data, .. })
            if (peer.is_none() || *peer_fin || *read_closed) && data.is_empty())
    }

    /// Flush the legacy/pre-accept queue to a newly offered receive ring.
    /// Release the prefix only after the destination has committed it.
    pub(crate) fn drain_to(
        &mut self,
        owner: Client,
        id: u32,
        mut write: impl FnMut(&[u8]) -> usize,
    ) -> usize {
        let Ok(Socket {
            state: State::Stream { data, .. },
            ..
        }) = self.socket_mut(owner, id)
        else {
            return 0;
        };
        let (a, b) = data.as_slices();
        let mut n = write(a).min(a.len());
        if n == a.len() && !b.is_empty() {
            n += write(b).min(b.len());
        }
        data.drain(..n);
        n
    }

    /// Resolve the peer in the namespace before a direct ring transfer.
    /// A read shutdown acknowledges and discards future data.
    pub(crate) fn destination(&self, owner: Client, id: u32) -> Result<(Client, u32, bool)> {
        let State::Stream {
            peer, write_closed, ..
        } = self.socket(owner, id)?.state
        else {
            return Err(-(errno::ENOTCONN as i32));
        };
        let peer = peer
            .filter(|_| !write_closed)
            .ok_or(-(errno::EPIPE as i32))?;
        let remote = self.sockets.get(&peer).ok_or(-(errno::EPIPE as i32))?;
        let State::Stream { read_closed, .. } = remote.state else {
            return Err(-(errno::ENOTCONN as i32));
        };
        Ok((remote.owner, peer, read_closed))
    }

    /// Socket `id` of `owner` becomes `to`'s (stage B4: a stream accepted on
    /// a listener another connection adopted is that connection's).
    pub(crate) fn give(&mut self, owner: Client, id: u32, to: Client) -> Result<()> {
        self.check_quota(to, 1)?;
        self.socket_mut(owner, id)?.owner = to;
        Ok(())
    }

    /// Socket `id` of `owner` as an adoption reports it (stage B4).
    pub(crate) fn facts(&self, owner: Client, id: u32) -> Option<abi::net::SocketFactsV1> {
        use abi::net::*;
        let socket = self.socket(owner, id).ok()?;
        let mut facts = SocketFactsV1 {
            kind: SOCKET_FACT_LOCAL_V1 | SOCKET_FACT_LOCAL_SET_V1,
            local_port: socket.port,
            ..SocketFactsV1::default()
        };
        facts.local_ip[..4].copy_from_slice(&[127, 0, 0, 1]);
        match &socket.state {
            State::Bound => facts.phase = SOCKET_PHASE_BOUND_V1,
            State::Listening { .. } => facts.phase = SOCKET_PHASE_LISTENING_V1,
            State::Stream {
                remote_port,
                read_closed,
                write_closed,
                ..
            } => {
                facts.phase = SOCKET_PHASE_CONNECTED_V1;
                facts.kind |= SOCKET_FACT_PEER_SET_V1
                    | if *read_closed {
                        SOCKET_FACT_SHUT_RD_V1
                    } else {
                        0
                    }
                    | if *write_closed {
                        SOCKET_FACT_SHUT_WR_V1
                    } else {
                        0
                    };
                facts.peer_port = *remote_port;
                facts.peer_ip[..4].copy_from_slice(&[127, 0, 0, 1]);
            }
        }
        Some(facts)
    }

    pub(crate) fn accept(&mut self, owner: Client, id: u32) -> Result<(u32, u16, u16)> {
        let State::Listening { pending, .. } = &mut self.socket_mut(owner, id)?.state else {
            return Err(-(errno::EINVAL as i32));
        };
        let accepted = pending.pop_front().ok_or(-(errno::EAGAIN as i32))?;
        let s = self.socket(owner, accepted)?;
        let State::Stream { remote_port, .. } = s.state else {
            return Err(-(errno::EINVAL as i32));
        };
        Ok((accepted, s.port, remote_port))
    }

    pub(crate) fn write(
        &mut self,
        owner: Client,
        id: u32,
        bytes: &[u8],
    ) -> Result<(usize, Client, u32)> {
        let (remote_owner, peer, discard) = self.destination(owner, id)?;
        if discard {
            return Ok((bytes.len(), remote_owner, peer));
        }
        let remote = self.socket_mut(remote_owner, peer)?;
        let State::Stream { data, .. } = &mut remote.state else {
            return Err(-(errno::ENOTCONN as i32));
        };
        let n = bytes.len().min(RECEIVE_BYTES - data.len());
        if n == 0 && !bytes.is_empty() {
            return Err(-(errno::EAGAIN as i32));
        }
        data.extend(&bytes[..n]);
        remote.arrived = remote.arrived.wrapping_add(n as u32);
        Ok((n, remote.owner, peer))
    }

    pub(crate) fn receive(
        &mut self,
        owner: Client,
        id: u32,
        dst: &mut [u8],
        peek: bool,
    ) -> Result<usize> {
        #[cfg(all(
            feature = "resident-images",
            target_os = "none",
            target_arch = "aarch64"
        ))]
        let secondary = libos_common::resident::executing() == 2;
        #[cfg(not(all(
            feature = "resident-images",
            target_os = "none",
            target_arch = "aarch64"
        )))]
        let secondary = false;
        self.receive_on(owner, id, dst, peek, secondary)
    }

    pub(crate) fn receive_on(
        &mut self,
        owner: Client,
        id: u32,
        dst: &mut [u8],
        peek: bool,
        secondary: bool,
    ) -> Result<usize> {
        if !dst.is_empty() && self.take_reset(owner, id) {
            return Err(-(errno::ECONNRESET as i32));
        }
        let socket = self.socket_mut(owner, id)?;
        let State::Stream {
            peer,
            peer_fin,
            read_closed,
            data,
            ..
        } = &mut socket.state
        else {
            return Err(-(errno::ENOTCONN as i32));
        };
        if data.is_empty() && peer.is_some() && !*peer_fin && !*read_closed && !dst.is_empty() {
            return Err(-(errno::EAGAIN as i32));
        }
        let n = dst.len().min(data.len());
        if secondary {
            // One copy per contiguous span, even when the ring wraps.
            let (a, b) = data.as_slices();
            let prefix = a.len().min(n);
            dst[..prefix].copy_from_slice(&a[..prefix]);
            dst[prefix..n].copy_from_slice(&b[..n - prefix]);
        } else {
            for (out, byte) in dst.iter_mut().zip(data.iter()).take(n) {
                *out = *byte;
            }
        }
        if !peek {
            #[cfg(any(test, feature = "resident-images"))]
            {
                let slot = usize::from(secondary);
                socket.consumed[slot] = socket.consumed[slot].saturating_add(n as u64);
            }
            data.drain(..n);
        }
        Ok(n)
    }

    /// The diagnostic can attest only to its own exact loopback frame,
    /// never inspect or return arbitrary bytes from a named socket.
    #[cfg(any(test, feature = "resident-images"))]
    pub(crate) fn observe_frame(
        &self,
        request: abi::net::resident::Request,
    ) -> Option<(abi::net::resident::Pair, [u64; 2], [u8; 32])> {
        use abi::net::resident::{Pair, Phase};
        use sha2::{Digest, Sha256};
        if !request.valid() {
            return None;
        }
        let expected = request.frame();
        let queued = if request.phase == Phase::Drained {
            &[][..]
        } else {
            expected.as_slice()
        };
        let mut found = None;
        for (&id, socket) in &self.sockets {
            if socket.port != request.listener || socket.owns_port || socket.owner.connection == 0 {
                continue;
            }
            let State::Stream {
                peer: Some(src),
                remote_port,
                data,
                peer_fin: false,
                peer_reset: false,
                read_closed: false,
                write_closed: false,
            } = &socket.state
            else {
                continue;
            };
            if *remote_port != request.source
                || socket.consumed != request.consumed()
                || !data.iter().eq(queued.iter())
            {
                continue;
            }
            let sender = self.sockets.get(src)?;
            if sender.port != request.source
                || sender.owner != socket.owner
                || !sender.owns_port
                || !matches!(&sender.state,State::Stream{peer:Some(dst),remote_port,read_closed:false,write_closed:false,
                    peer_reset:false,peer_fin:false,..} if *dst==id && *remote_port==request.listener)
            {
                continue;
            }
            let pair = Pair {
                connection: socket.owner.connection,
                sender: *src,
                receiver: id,
                namespace: socket.owner.namespace,
            };
            let (a, b) = data.as_slices();
            let hash = Sha256::new()
                .chain_update(a)
                .chain_update(b)
                .finalize()
                .into();
            if found.replace((pair, socket.consumed, hash)).is_some() {
                return None;
            }
        }
        found
    }

    #[cfg(any(test, feature = "resident-images"))]
    pub(crate) fn holds_pair(&self, pair: abi::net::resident::Pair) -> bool {
        let owner = Client {
            pid: 0,
            namespace: pair.namespace,
            connection: pair.connection,
        };
        self.peer(owner, pair.sender) == Some((owner, pair.receiver))
            && self.peer(owner, pair.receiver) == Some((owner, pair.sender))
    }

    pub(crate) fn close(&mut self, owner: Client, id: u32) -> Result<()> {
        self.socket(owner, id)?;
        let sock = self.sockets.remove(&id).unwrap();
        match sock.state {
            State::Listening { pending, .. } => {
                for child in pending {
                    let _ = self.close(owner, child);
                }
            }
            State::Stream { peer: Some(id), .. } => {
                if let Some(Socket {
                    state: State::Stream { peer, .. },
                    ..
                }) = self.sockets.get_mut(&id)
                {
                    *peer = None;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn second_image_receives_both_spans_of_a_wrapped_queue_without_counting_peeks() {
        let owner = Client {
            pid: 0,
            namespace: 0,
            connection: 34,
        };
        let mut tcp = LocalTcp::new();
        let (l, port) = tcp.bind(owner, 0).unwrap();
        tcp.listen(owner, l, 1).unwrap();
        let (writer, ..) = tcp.connect(owner, port).unwrap();
        let (reader, ..) = tcp.accept(owner, l).unwrap();
        tcp.write(owner, writer, b"abcdefgh").unwrap();
        let mut prefix = [0; 5];
        assert_eq!(
            tcp.receive_on(owner, reader, &mut prefix, false, false),
            Ok(5)
        );
        assert_eq!(prefix, *b"abcde");
        tcp.write(owner, writer, b"ijklm").unwrap();
        let State::Stream { data, .. } = &tcp.socket(owner, reader).unwrap().state else {
            panic!()
        };
        assert!(!data.as_slices().1.is_empty());
        let mut got = [0; 8];
        assert_eq!(tcp.receive_on(owner, reader, &mut got, true, true), Ok(8));
        assert_eq!(got, *b"fghijklm");
        got.fill(0);
        assert_eq!(tcp.receive_on(owner, reader, &mut got, false, true), Ok(8));
        assert_eq!(got, *b"fghijklm");
        assert_eq!(tcp.socket(owner, reader).unwrap().consumed, [5, 8]);
        assert!(!tcp.ready(owner, reader));
    }

    fn client(pid: u32, namespace: u32) -> Client {
        Client {
            pid,
            namespace,
            connection: 0,
        }
    }

    /// Stage B4: an adoption reports each phase of a loopback socket, and a
    /// stream accepted on an adopted listener becomes the adopter's; another
    /// client reaches neither.
    #[test]
    fn facts_report_each_phase_and_an_accepted_stream_is_given_to_its_taker() {
        use abi::net::*;
        let maker = client(10, 0);
        let taker = client(11, 0);
        let stranger = client(12, 0);
        let mut tcp = LocalTcp::new();
        let (listener, port) = tcp.bind(maker, 0).unwrap();
        let bound = tcp.facts(maker, listener).unwrap();
        assert_eq!(
            (bound.phase, bound.local_port),
            (SOCKET_PHASE_BOUND_V1, port)
        );
        assert_ne!(bound.kind & SOCKET_FACT_LOCAL_V1, 0);
        assert_eq!(bound.kind & SOCKET_FACT_PEER_SET_V1, 0);
        tcp.listen(maker, listener, 4).unwrap();
        assert_eq!(
            tcp.facts(maker, listener).unwrap().phase,
            SOCKET_PHASE_LISTENING_V1
        );
        assert_eq!(tcp.facts(stranger, listener), None);
        let (outgoing, local_port, _, _) = tcp.connect(stranger, port).unwrap();
        let (accepted, _, remote) = tcp.accept(maker, listener).unwrap();
        assert_eq!(remote, local_port);
        tcp.give(maker, accepted, taker).unwrap();
        assert!(!tcp.owns(maker, accepted) && tcp.owns(taker, accepted));
        assert_eq!(
            tcp.give(maker, accepted, stranger),
            Err(-(errno::EBADF as i32))
        );
        let stream = tcp.facts(taker, accepted).unwrap();
        assert_eq!(
            (stream.phase, stream.peer_port),
            (SOCKET_PHASE_CONNECTED_V1, local_port)
        );
        assert_ne!(stream.kind & SOCKET_FACT_PEER_SET_V1, 0);
        // The stream still reaches its peer.
        assert_eq!(tcp.write(taker, accepted, b"hi").unwrap().0, 2);
        let mut got = [0u8; 2];
        assert_eq!(tcp.receive(stranger, outgoing, &mut got, false), Ok(2));
        tcp.shutdown_write(taker, accepted).unwrap();
        assert_ne!(
            tcp.facts(taker, accepted).unwrap().kind & SOCKET_FACT_SHUT_WR_V1,
            0
        );
    }

    /// Stage B4-2d: the readiness a connection's loopback socket publishes,
    /// as Linux poll reports it, and a state word that moves with each change.
    #[test]
    fn loopback_levels_follow_accept_data_room_and_both_ends_of_the_stream() {
        use abi::compat_connection::{
            LEVEL_ERR_V1 as ERR, LEVEL_HUP_V1 as HUP, LEVEL_IN_V1 as IN, LEVEL_OUT_V1 as OUT,
            LEVEL_RDHUP_V1 as RDHUP,
        };
        let mut tcp = LocalTcp::new();
        let server = Client {
            pid: 0,
            namespace: 0,
            connection: 7,
        };
        let browser = Client {
            pid: 0,
            namespace: 0,
            connection: 9,
        };
        let (listener, port) = tcp.bind(server, 1455).unwrap();
        assert_eq!(port, 1455);
        assert_eq!(tcp.levels(server, listener).map(|l| l.0), Some(0));
        tcp.listen(server, listener, 4).unwrap();
        let idle = tcp.levels(server, listener).unwrap();
        assert_eq!(idle.0, 0);
        // Another connection's client may not see this connection's socket.
        assert_eq!(tcp.levels(browser, listener), None);
        let (out, _, _, _) = tcp.connect(browser, port).unwrap();
        let pending = tcp.levels(server, listener).unwrap();
        assert_eq!(pending.0, IN);
        assert_ne!(pending.1, idle.1);
        let (inc, _, _) = tcp.accept(server, listener).unwrap();
        assert_eq!(tcp.levels(server, listener).unwrap().0, 0);
        assert_eq!(tcp.levels(browser, out).unwrap().0, OUT);
        assert_eq!(tcp.levels(server, inc).unwrap().0, OUT);
        let mut ids = alloc::vec::Vec::new();
        tcp.sockets_of(server, |id| ids.push(id));
        assert_eq!(ids, [listener, inc]);
        // Bytes make the reader readable; a full queue stops the writer.
        let request = [7u8; RECEIVE_BYTES];
        assert_eq!(tcp.write(browser, out, &request).unwrap().0, RECEIVE_BYTES);
        assert_eq!(tcp.levels(server, inc).unwrap().0, IN | OUT);
        assert_eq!(tcp.levels(browser, out).unwrap().0, 0);
        let mut got = [0u8; 100];
        let before = tcp.levels(server, inc).unwrap();
        assert_eq!(tcp.receive(server, inc, &mut got, false), Ok(100));
        assert_eq!(tcp.levels(server, inc).unwrap(), before);
        assert_eq!(tcp.levels(browser, out).unwrap().0, OUT);
        // As many read and come: as many wait, but there is something new.
        assert_eq!(tcp.write(browser, out, &got).unwrap().0, 100);
        let after = tcp.levels(server, inc).unwrap();
        assert!(after.0 == before.0 && after.1 != before.1);
        // A half close is end of input for the reader (after the bytes).
        tcp.shutdown_write(browser, out).unwrap();
        assert_eq!(tcp.levels(server, inc).unwrap().0, IN | OUT | RDHUP);
        tcp.close(server, inc).unwrap();
        // The writer's peer is gone: readable end of file, hung up.
        assert_eq!(tcp.levels(browser, out).unwrap().0, IN | OUT | RDHUP | HUP);
        // An abort is an error for the other end.
        let (out2, _, _, _) = tcp.connect(browser, port).unwrap();
        let (inc2, _, _) = tcp.accept(server, listener).unwrap();
        tcp.abort(browser, out2).unwrap();
        assert_eq!(
            tcp.levels(server, inc2).unwrap().0,
            IN | OUT | RDHUP | ERR | HUP
        );
    }

    #[test]
    fn abort_preserves_committed_prefix_and_delivers_one_reset_instead_of_fin() {
        let mut tcp = LocalTcp::new();
        let a = client(1, 1);
        let b = client(2, 1);
        let (listener, port) = tcp.bind(b, 0).unwrap();
        tcp.listen(b, listener, 1).unwrap();
        let (first, _, _, _) = tcp.connect(a, port).unwrap();
        let (second, _, _) = tcp.accept(b, listener).unwrap();
        tcp.write(a, first, b"rst").unwrap();
        tcp.abort(a, first).unwrap();
        let mut bytes = [0; 3];
        assert_eq!(tcp.receive(b, second, &mut bytes, true), Ok(3));
        assert_eq!(tcp.receive(b, second, &mut bytes, false), Ok(3));
        assert_eq!(bytes, *b"rst");
        assert_eq!(
            tcp.receive(b, second, &mut bytes, false),
            Err(-(errno::ECONNRESET as i32))
        );
        assert_eq!(tcp.receive(b, second, &mut bytes, false), Ok(0));
    }

    #[test]
    fn preaccept_queue_transfers_only_committed_bytes_before_fin_and_survives_read_shutdown() {
        let mut tcp = LocalTcp::new();
        let a = client(1, 0);
        let b = client(2, 0);
        let (listener, port) = tcp.bind(b, 0).unwrap();
        tcp.listen(b, listener, 2).unwrap();
        let (old, _, _, _) = tcp.connect(a, port).unwrap();
        tcp.cancel_connect(a, old, b, listener);
        assert_eq!(tcp.next_accept(b, listener), Err(-(errno::EAGAIN as i32)));
        let (out, _, _, _) = tcp.connect(a, port).unwrap();
        let id = tcp.next_accept(b, listener).unwrap();
        assert_ne!(out, old);
        tcp.write(a, out, b"before accept").unwrap();
        tcp.shutdown_write(a, out).unwrap();
        assert_eq!(tcp.accept(b, listener).unwrap().0, id);
        assert_eq!(
            tcp.drain_to(b, id, |buf| {
                assert_eq!(buf, b"before accept");
                7
            }),
            7
        );
        assert!(!tcp.end_of_input(b, id));
        assert_eq!(
            tcp.drain_to(b, id, |buf| {
                assert_eq!(buf, b"accept");
                buf.len()
            }),
            6
        );
        assert!(tcp.end_of_input(b, id));
        assert!(tcp.write(a, out, b"x").is_err());
        tcp.write(b, id, b"response").unwrap();
        tcp.shutdown_read(a, out).unwrap();
        assert_eq!(tcp.write(b, id, b"discard"), Ok((7, a, out)));
        let mut data = [0; 8];
        assert_eq!(tcp.receive(a, out, &mut data, false), Ok(8));
        assert_eq!(&data, b"response");
        assert_eq!(tcp.receive(a, out, &mut data, false), Ok(0));
    }

    #[test]
    fn callback_delivers_real_peer_data_with_backpressure_and_eof() {
        let mut tcp = LocalTcp::new();
        let server = client(7, 0);
        let browser = client(8, 0);
        let (listener, port) = tcp.bind(server, 1455).unwrap();
        tcp.listen(server, listener, 1).unwrap();
        assert_eq!(tcp.accept(server, listener), Err(-(errno::EAGAIN as i32)));
        let (out, from, notified, ready) = tcp.connect(browser, port).unwrap();
        assert_eq!((notified, ready), (server, listener));
        assert!(tcp.ready(server, listener));
        assert_eq!(tcp.connect(browser, port), Err(-(errno::EAGAIN as i32)));
        let (socket, local, remote) = tcp.accept(server, listener).unwrap();
        assert_eq!((local, remote), (port, from));
        assert!(!tcp.ready(server, listener));
        assert_eq!(
            tcp.write(browser, out, b"GET /callback").unwrap(),
            (13, server, socket)
        );
        let mut preview = [0; 3];
        for _ in 0..2 {
            assert_eq!(tcp.receive(server, socket, &mut preview, true), Ok(3));
            assert_eq!(preview, *b"GET");
            assert!(tcp.ready(server, socket));
        }
        let mut bytes = [0u8; 32];
        let n = tcp.receive(server, socket, &mut bytes, false).unwrap();
        assert_eq!(&bytes[..n], b"GET /callback");
        let full = alloc::vec![5u8;RECEIVE_BYTES+1];
        assert_eq!(tcp.write(server, socket, &full).unwrap().0, RECEIVE_BYTES);
        assert_eq!(
            tcp.write(server, socket, b"x"),
            Err(-(errno::EAGAIN as i32))
        );
        tcp.close(server, socket).unwrap();
        assert_eq!(tcp.write(browser, out, b"x"), Err(-(errno::EPIPE as i32)));
        let mut all = alloc::vec![0u8;RECEIVE_BYTES];
        assert_eq!(
            tcp.receive(browser, out, &mut all, false),
            Ok(RECEIVE_BYTES)
        );
        assert_eq!(all, &full[..RECEIVE_BYTES]);
        assert_eq!(tcp.receive(browser, out, &mut bytes, false), Ok(0));
    }

    #[test]
    fn namespace_and_full_client_identity_control_ports_and_handles() {
        let mut tcp = LocalTcp::new();
        let server = client(1, 3);
        let other = client(2, 3);
        let separate = client(1, 4);
        let (id, port) = tcp.bind(server, 1455).unwrap();
        tcp.listen(server, id, 1).unwrap();
        assert_eq!(tcp.bind(other, port), Err(-(errno::EADDRINUSE as i32)));
        assert_eq!(
            tcp.connect(separate, port),
            Err(-(errno::ECONNREFUSED as i32))
        );
        assert_eq!(tcp.close(other, id), Err(-(errno::EBADF as i32)));
        assert_eq!(tcp.listen(separate, id, 1), Err(-(errno::EBADF as i32)));
        assert!(tcp.bind(separate, port).is_ok());
        let (client_id, _, _, _) = tcp.connect(other, port).unwrap();
        tcp.release_client(server);
        assert_eq!(tcp.receive(other, client_id, &mut [0; 1], false), Ok(0));
        assert!(tcp.bind(other, port).is_ok());
    }
}
