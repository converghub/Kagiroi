//! The supervisor owns the reply endpoints and registers each operation before
//! dispatch. The native LibOS WaitMux delivers its signal or cancellation.
use kagiroi_rt::{WaitMux, WaitObject, WaitObjectClassV1};
use std::cell::RefCell;
use std::collections::BTreeMap;

const MAX_IN_FLIGHT: usize = 64;
const REPLY: WaitObject = WaitObject {
    object_id: 1,
    class: WaitObjectClassV1::Doorbell,
};

#[derive(Default)]
struct Replies {
    sequence: u64,
    pending: BTreeMap<u64, (u32, WaitMux<1>)>,
}

thread_local! {
    static REPLIES: RefCell<Replies> = RefCell::default();
}

/// How many registered replies are neither answered nor cancelled.
pub(super) fn pending() -> u32 {
    REPLIES.with_borrow(|r| r.pending.len() as u32)
}

pub(super) fn waiting_for(owner: u32) -> bool {
    REPLIES.with_borrow(|r| r.pending.values().any(|(pid, _)| *pid == owner))
}

#[unsafe(no_mangle)]
pub extern "C" fn register_reply(pid: u32) -> u64 {
    if !abi::proc::is_dynamic_pid_v1(pid)
        || !super::SYSTEM.with_borrow(Option::is_some)
        || !super::handover::live(pid)
    {
        return 0;
    }
    REPLIES.with_borrow_mut(|r| {
        if r.pending.len() >= MAX_IN_FLIGHT {
            return 0;
        }
        let Some(ticket) = r.sequence.checked_add(1) else {
            return 0;
        };
        let mut mux = WaitMux::new();
        if mux.register(REPLY).is_err() {
            return 0;
        }
        r.sequence = ticket;
        r.pending.insert(ticket, (pid, mux));
        ticket
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn consume_reply(pid: u32, ticket: u64, cancel: bool) -> bool {
    REPLIES.with_borrow_mut(|r| {
        let Some((owner, mux)) = r.pending.get_mut(&ticket) else {
            return false;
        };
        if *owner != pid || (!cancel && !super::handover::live(pid)) {
            return false;
        }
        let signal = if cancel {
            mux.cancel(REPLY.object_id)
        } else {
            mux.notify_object(REPLY.object_id)
        };
        if signal.is_err()
            || !mux.poll_next().is_some_and(|ready| {
                ready.object_id == REPLY.object_id
                    && ready.class == REPLY.class
                    && ready.cancelled == cancel
            })
        {
            return false;
        }
        r.pending.remove(&ticket);
        true
    })
}
