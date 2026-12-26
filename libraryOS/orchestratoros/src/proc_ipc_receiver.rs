//! The receiving side of process IPC.
//!
//! The receiver registers a request before the process that answers it runs.
//! A notification says only "look at the shared page again": it may arrive
//! late, twice, or once for several changes. A reply is adopted when it
//! matches the registered request, and for one request that happens once;
//! every later look finds nothing new.
use abi::proc_ipc::{
    PROC_IPC_MAGIC, PROC_IPC_REPLY_MAX, PROC_IPC_RESP_XOR, PROC_IPC_VERSION_V1, ProcIpcSharedV1,
};
use alloc::collections::BTreeMap;
use kagiroi_rt::proc_ipc::derive_request_token;
use kagiroi_rt::{WaitMux, WaitObject, WaitObjectClassV1};

/// Requests one receiver waits on at a time.
pub const PROC_IPC_MAX_PENDING: usize = 32;

const REPLY: WaitObject = WaitObject {
    object_id: 1,
    class: WaitObjectClassV1::Doorbell,
};

struct Pending {
    request: u64,
    mux: WaitMux<1>,
}

/// The reply the receiver adopted for one request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcIpcAdoptedV1 {
    pub request: u64,
    reply: [u8; PROC_IPC_REPLY_MAX],
    len: usize,
}

impl ProcIpcAdoptedV1 {
    pub fn reply(&self) -> &[u8] {
        &self.reply[..self.len]
    }
}

/// What looking at the shared page again found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcIpcRecheckV1 {
    /// The registered request has its reply now; it was adopted by this look.
    Adopted,
    /// No reply for a registered request: none yet, one that does not match,
    /// or one that was adopted before.
    NothingNew,
}

/// One receiver's requests, by the process expected to answer each.
#[derive(Default)]
pub struct ProcIpcReceiverV1 {
    pending: BTreeMap<u32, Pending>,
    adopted: BTreeMap<u32, ProcIpcAdoptedV1>,
}

impl ProcIpcReceiverV1 {
    pub const fn new() -> Self {
        Self {
            pending: BTreeMap::new(),
            adopted: BTreeMap::new(),
        }
    }

    /// Registers the request `(trace, nonce)` that `sender` is to answer and
    /// returns its token. `None` when `sender` already has a request here, or
    /// the receiver waits on as many as it may.
    pub fn expect(&mut self, sender: u32, trace: u64, nonce: u32) -> Option<u64> {
        if sender == 0
            || self.pending.contains_key(&sender)
            || self.adopted.contains_key(&sender)
            || self.pending.len() + self.adopted.len() >= PROC_IPC_MAX_PENDING
        {
            return None;
        }
        let mut mux = WaitMux::new();
        mux.register(REPLY).ok()?;
        let request = derive_request_token(trace, nonce);
        self.pending.insert(sender, Pending { request, mux });
        Some(request)
    }

    /// Looks at `sender`'s shared page, as a notification asks.
    pub fn recheck(&mut self, sender: u32, page: &ProcIpcSharedV1) -> ProcIpcRecheckV1 {
        let Some(pending) = self.pending.get_mut(&sender) else {
            return ProcIpcRecheckV1::NothingNew;
        };
        let len = page.reply_len as usize;
        if page.magic != PROC_IPC_MAGIC
            || page.version != PROC_IPC_VERSION_V1
            || page.status != 1
            || page.request != pending.request
            || page.response != pending.request ^ PROC_IPC_RESP_XOR
            || len > PROC_IPC_REPLY_MAX
        {
            return ProcIpcRecheckV1::NothingNew;
        }
        // The same wait object as every reply the supervisor waits on: it
        // becomes ready once, and is consumed with the registration.
        if pending.mux.notify_object(REPLY.object_id).is_err()
            || !pending.mux.poll_next().is_some_and(|ready| {
                ready.object_id == REPLY.object_id && ready.class == REPLY.class && !ready.cancelled
            })
        {
            return ProcIpcRecheckV1::NothingNew;
        }
        let request = pending.request;
        self.pending.remove(&sender);
        let mut reply = [0; PROC_IPC_REPLY_MAX];
        reply[..len].copy_from_slice(&page.reply[..len]);
        self.adopted.insert(
            sender,
            ProcIpcAdoptedV1 {
                request,
                reply,
                len,
            },
        );
        ProcIpcRecheckV1::Adopted
    }

    /// The reply adopted for `sender`'s request, if one was.
    pub fn adopted(&self, sender: u32) -> Option<&ProcIpcAdoptedV1> {
        self.adopted.get(&sender)
    }

    /// True while `sender`'s request still waits for its reply.
    pub fn waits_on(&self, sender: u32) -> bool {
        self.pending.contains_key(&sender)
    }

    /// `sender` has ended: a request still waiting is cancelled, and what was
    /// adopted from it is dropped. Returns whether anything was held.
    pub fn forget(&mut self, sender: u32) -> bool {
        let cancelled = self.pending.remove(&sender).is_some_and(|mut pending| {
            pending.mux.cancel(REPLY.object_id).is_ok()
                && pending.mux.poll_next().is_some_and(|ready| ready.cancelled)
        });
        self.adopted.remove(&sender).is_some() || cancelled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SENDER: u32 = 0x0001_0040;
    const OTHER: u32 = 0x0002_0040;

    fn answered(request: u64, reply: &[u8]) -> ProcIpcSharedV1 {
        let mut page = ProcIpcSharedV1 {
            magic: PROC_IPC_MAGIC,
            version: PROC_IPC_VERSION_V1,
            request,
            response: request ^ PROC_IPC_RESP_XOR,
            status: 1,
            reply_len: reply.len() as u32,
            ..Default::default()
        };
        page.reply[..reply.len()].copy_from_slice(reply);
        page
    }

    #[test]
    fn a_reply_is_adopted_once_however_often_the_receiver_is_notified() {
        let mut receiver = ProcIpcReceiverV1::new();
        let request = receiver.expect(SENDER, 0x1234, 7).unwrap();
        assert_eq!(request, derive_request_token(0x1234, 7));
        let page = answered(request, b"pong");
        assert_eq!(receiver.recheck(SENDER, &page), ProcIpcRecheckV1::Adopted);
        assert_eq!(receiver.adopted(SENDER).unwrap().reply(), b"pong");
        assert_eq!(receiver.adopted(SENDER).unwrap().request, request);
        // The same notification again, and the same page again.
        for _ in 0..3 {
            assert_eq!(
                receiver.recheck(SENDER, &page),
                ProcIpcRecheckV1::NothingNew
            );
        }
        assert_eq!(receiver.adopted(SENDER).unwrap().reply(), b"pong");
        assert!(!receiver.waits_on(SENDER));
    }

    #[test]
    fn a_notification_before_the_reply_changes_nothing_and_the_reply_is_still_adopted() {
        let mut receiver = ProcIpcReceiverV1::new();
        let request = receiver.expect(SENDER, 9, 9).unwrap();
        let mut early = answered(request, b"pong");
        early.status = 0;
        assert_eq!(
            receiver.recheck(SENDER, &early),
            ProcIpcRecheckV1::NothingNew
        );
        assert!(receiver.waits_on(SENDER) && receiver.adopted(SENDER).is_none());
        assert_eq!(
            receiver.recheck(SENDER, &answered(request, b"pong")),
            ProcIpcRecheckV1::Adopted
        );
    }

    #[test]
    fn a_reply_to_another_request_or_from_another_process_is_not_adopted() {
        let mut receiver = ProcIpcReceiverV1::new();
        let request = receiver.expect(SENDER, 1, 1).unwrap();
        let stale = derive_request_token(1, 2);
        for page in [
            answered(stale, b"pong"),
            ProcIpcSharedV1 {
                response: request,
                ..answered(request, b"pong")
            },
            ProcIpcSharedV1 {
                magic: 0,
                ..answered(request, b"pong")
            },
            ProcIpcSharedV1 {
                version: 2,
                ..answered(request, b"pong")
            },
            ProcIpcSharedV1 {
                reply_len: PROC_IPC_REPLY_MAX as u32 + 1,
                ..answered(request, b"pong")
            },
        ] {
            assert_eq!(
                receiver.recheck(SENDER, &page),
                ProcIpcRecheckV1::NothingNew
            );
        }
        // A process nobody registered a request for.
        assert_eq!(
            receiver.recheck(OTHER, &answered(request, b"pong")),
            ProcIpcRecheckV1::NothingNew
        );
        assert!(receiver.waits_on(SENDER) && receiver.adopted(OTHER).is_none());
    }

    #[test]
    fn one_process_answers_one_request_and_the_receiver_waits_on_a_bounded_number() {
        let mut receiver = ProcIpcReceiverV1::new();
        assert!(receiver.expect(0, 1, 1).is_none());
        assert!(receiver.expect(SENDER, 1, 1).is_some());
        assert!(receiver.expect(SENDER, 2, 2).is_none());
        for extra in 1..PROC_IPC_MAX_PENDING as u32 {
            assert!(receiver.expect(SENDER + extra, 1, extra).is_some());
        }
        assert!(receiver.expect(OTHER, 3, 3).is_none());
        // Ending a process frees its place, waiting or adopted.
        assert!(receiver.forget(SENDER));
        assert!(!receiver.forget(SENDER));
        assert!(receiver.expect(OTHER, 3, 3).is_some());
    }

    #[test]
    fn a_process_that_ended_leaves_nothing_for_the_next_one_in_its_place() {
        let mut receiver = ProcIpcReceiverV1::new();
        let old = receiver.expect(SENDER, 5, 5).unwrap();
        assert_eq!(
            receiver.recheck(SENDER, &answered(old, b"pong")),
            ProcIpcRecheckV1::Adopted
        );
        assert!(receiver.forget(SENDER));
        // The next generation of the slot has another PID and another request.
        let new = receiver.expect(OTHER, 6, 6).unwrap();
        assert_ne!(old, new);
        // The old process's page, or its old request, says nothing to it.
        assert_eq!(
            receiver.recheck(OTHER, &answered(old, b"pong")),
            ProcIpcRecheckV1::NothingNew
        );
        assert_eq!(
            receiver.recheck(SENDER, &answered(old, b"pong")),
            ProcIpcRecheckV1::NothingNew
        );
        assert!(receiver.waits_on(OTHER) && receiver.adopted(OTHER).is_none());
    }
}
