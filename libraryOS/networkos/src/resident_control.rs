//! Isolated two-image diagnostic, on the existing DisplayOS-only v1 slot.
//! No selection is made by a socket payload, an unprivileged caller, a
//! merely prepared answer or a full response queue.
use crate::net::local_tcp::LocalTcp;
use abi::errno;
use abi::net::resident::{OPCODE, Phase, Receipt, Request};
use kagiroi_compat_rt::net_socket::NetSockRpcMsg as Message;
use libos_common::spawn_policy::{DISPLAYOS_PID, NETWORKOS_PID};

#[derive(Default)]
pub(crate) struct Control {
    last: Option<Receipt>,
    pending: Option<Receipt>,
}

impl Control {
    pub(crate) fn secondary(&self) -> bool {
        self.last.is_some_and(|r| r.request.generation % 2 == 1)
    }

    pub(crate) fn retire_closed(&mut self, local: &LocalTcp) {
        if self.last.is_some_and(|r| !local.holds_pair(r.pair)) {
            self.last = None;
        }
        if self.pending.is_some_and(|r| !local.holds_pair(r.pair)) {
            self.pending = None;
        }
    }

    fn follows(&self, req: Request) -> bool {
        req.follows(self.last.map(|v| v.request))
    }

    pub(crate) fn answer(
        &mut self,
        slot: usize,
        client: u32,
        namespace: u32,
        msg: &Message,
        local: &LocalTcp,
        identify: impl FnOnce() -> Option<(u32, u32, [u8; 32])>,
    ) -> Message {
        let mut response = crate::connection::answer_to(msg);
        let proposed = (|| -> Result<Receipt, isize> {
            if slot != abi::net::NET_XCHAN_V1_SLOT_NETWORK || client != DISPLAYOS_PID {
                return Err(errno::EPERM);
            }
            if msg.opcode != OPCODE
                || msg.errno != 0
                || msg.sock_id != 0
                || msg.req_id == 0
                || msg.trace_id == 0
                || msg.payload_len as usize != Request::SIZE
                || (
                    msg.src_ip,
                    msg.dst_ip,
                    msg.local_port,
                    msg.src_port,
                    msg.dst_port,
                ) != ([0; 4], [0; 4], 0, 0, 0)
            {
                return Err(errno::EINVAL);
            }
            let request = Request::decode(&msg.payload[..Request::SIZE]).ok_or(errno::EINVAL)?;
            if self.pending.is_some() || !self.follows(request) {
                return Err(errno::ESTALE);
            }
            let (pair, consumed, hash) = local.observe_frame(request).ok_or(errno::EIO)?;
            if pair.namespace != namespace || self.last.is_some_and(|prev| prev.pair != pair) {
                return Err(errno::EPERM);
            }
            let (pid, image, code) = identify().ok_or(errno::EIO)?;
            let row = Receipt {
                request,
                pid,
                image,
                code,
                pair,
                consumed,
                queued_sha256: hash,
                queued: if request.phase == Phase::Drained {
                    0
                } else {
                    128
                },
                rpc: msg.req_id,
                trace: msg.trace_id,
            };
            if pid != NETWORKOS_PID || !row.valid() {
                return Err(errno::EIO);
            }
            Ok(row)
        })();
        match proposed {
            Ok(row) => {
                self.pending = Some(row);
                response.payload[..Receipt::SIZE].copy_from_slice(&row.encode());
                response.payload_len = Receipt::SIZE as u16;
            }
            Err(code) => response.errno = -(code as i32),
        }
        response
    }

    /// Called only after publication to the response ring, including
    /// delayed publication. Returning true ends this iteration immediately.
    pub(crate) fn published(&mut self, msg: &Message) -> bool {
        if msg.opcode != OPCODE || msg.errno != 0 || msg.payload_len as usize != Receipt::SIZE {
            return false;
        }
        let Some(row) = Receipt::decode(&msg.payload[..Receipt::SIZE]) else {
            return false;
        };
        if self.pending != Some(row)
            || row.rpc != msg.req_id
            || row.trace != msg.trace_id
            || row.pid != NETWORKOS_PID
            || !self.follows(row.request)
            || self.last.is_some_and(|prev| prev.pair != row.pair)
        {
            return false;
        }
        self.pending = None;
        self.last = (row.request.phase != Phase::Drained).then_some(row);
        true
    }
}

#[cfg(all(
    feature = "resident-images",
    target_arch = "aarch64",
    target_os = "none"
))]
pub(crate) fn identity() -> Option<(u32, u32, [u8; 32])> {
    Some((
        kagiroi_rt::process::getpid().ok()?,
        libos_common::resident::executing(),
        libos_common::resident::text_digest()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net::local_tcp::Client;
    const OWNER: Client = Client {
        pid: 0,
        namespace: 0,
        connection: 777,
    };
    fn setup() -> (LocalTcp, u32, u32, Request) {
        let mut tcp = LocalTcp::new();
        let (l, listener) = tcp.bind(OWNER, 0).unwrap();
        tcp.listen(OWNER, l, 1).unwrap();
        let (tx, source, ..) = tcp.connect(OWNER, listener).unwrap();
        let (rx, ..) = tcp.accept(OWNER, l).unwrap();
        (
            tcp,
            tx,
            rx,
            Request {
                source,
                listener,
                generation: 1,
                phase: Phase::Before,
                nonce: *b"0123456789abcdef",
                job: 301,
                storage_seq: 7,
            },
        )
    }
    fn message(request: Request) -> Message {
        let mut msg = Message {
            opcode: OPCODE,
            req_id: 10,
            trace_id: 12,
            payload_len: Request::SIZE as u16,
            ..Message::default()
        };
        msg.payload[..Request::SIZE].copy_from_slice(&request.encode());
        msg
    }
    fn prepare(c: &mut Control, t: &LocalTcp, r: Request) -> Message {
        let image = if c.secondary() { 2 } else { 1 };
        c.answer(0, DISPLAYOS_PID, 0, &message(r), t, || {
            Some((NETWORKOS_PID, image, [image as u8; 32]))
        })
    }
    #[test]
    fn image_changes_only_when_published_and_every_receive_uses_the_new_image() {
        let (mut tcp, tx, rx, mut req) = setup();
        let mut c = Control::default();
        for g in 1..=4 {
            req.generation = g;
            req.phase = Phase::Before;
            req.storage_seq += 11;
            let frame = req.frame();
            tcp.write(OWNER, tx, &frame).unwrap();
            let answer = prepare(&mut c, &tcp, req);
            assert_eq!(answer.errno, 0);
            assert_eq!(c.secondary(), g % 2 == 0);
            assert!(c.published(&answer));
            assert!(!c.published(&answer));
            assert_eq!(c.secondary(), g % 2 == 1);
            assert_ne!(prepare(&mut c, &tcp, req).errno, 0);
            req.phase = Phase::After;
            let mut data = [0; 128];
            assert_eq!(
                tcp.receive_on(OWNER, rx, &mut data, true, c.secondary()),
                Ok(128)
            );
            let answer = prepare(&mut c, &tcp, req);
            assert!(c.published(&answer));
            assert_eq!(
                tcp.receive_on(OWNER, rx, &mut data[..31], false, c.secondary()),
                Ok(31)
            );
            assert_eq!(
                tcp.receive_on(OWNER, rx, &mut data[31..], false, c.secondary()),
                Ok(97)
            );
            assert_eq!(data, frame);
        }
        req.phase = Phase::Drained;
        let answer = prepare(&mut c, &tcp, req);
        assert!(c.published(&answer));
        assert!(!c.secondary());
        assert!(c.last.is_none());
    }
    #[test]
    fn other_slots_bad_frames_and_late_owner_changes_cannot_activate() {
        let (mut tcp, tx, _, r) = setup();
        let mut c = Control::default();
        assert_ne!(prepare(&mut c, &tcp, r).errno, 0);
        tcp.write(OWNER, tx, &r.frame()).unwrap();
        for (slot, pid, namespace) in [(1, 2, 0), (0, 1, 0), (0, 3, 0), (0, 2, 7)] {
            let msg = c.answer(slot, pid, namespace, &message(r), &tcp, || {
                panic!("foreign caller")
            });
            assert_ne!(msg.errno, 0);
            assert!(!c.published(&msg));
        }
        assert_ne!(
            prepare(
                &mut c,
                &tcp,
                Request {
                    nonce: *b"1123456789abcdef",
                    ..r
                }
            )
            .errno,
            0
        );
        let wrong = c.answer(0, 2, 0, &message(r), &tcp, || Some((4, 2, [7; 32])));
        assert!(!c.published(&wrong));
        let correct = prepare(&mut c, &tcp, r);
        assert!(c.published(&correct));
        assert!(c.secondary());
        tcp.close(OWNER, tx).unwrap();
        c.retire_closed(&tcp);
        assert!(!c.published(&correct));
        assert!(!c.secondary());
    }
}
