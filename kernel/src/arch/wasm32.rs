//! Browser execution domain. Each application has a private WebAssembly memory.
//! The first unit takes the root capability; every other unit is created for it.
#[path = "../cap/auth_core.rs"]
mod auth;
#[path = "../proc/exit_completion_core.rs"]
mod completion;
mod handover;
#[allow(
    dead_code,
    reason = "the browser records and acknowledges; terminal abort and worklists stay native"
)]
#[path = "../sched/notification_wake_core.rs"]
mod notification_wake_core;
mod notify;
#[allow(
    dead_code,
    reason = "the browser allocates PIDs and never admits caller-selected generations"
)]
#[path = "../proc/pid_generation_core.rs"]
mod pid;
/// The outcome type the notification mailbox reports to its publisher. The
/// native timer core that defines it also carries run-queue wake custody,
/// which has no counterpart here: a browser receiver takes its notifications
/// itself, so a publication is either handed over or its registration is gone.
mod timer_wake_core {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum WakeRejectReasonV1 {
        #[allow(dead_code, reason = "named by the mailbox's own tests only")]
        RegistrationCancelled,
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum WakePublicationV1 {
        Queued,
        #[allow(
            dead_code,
            reason = "a browser receiver never refuses its own notification"
        )]
        Rejected(WakeRejectReasonV1),
    }
}
use abi::proc::{PID_INDEX_BITS_V1, PID_RESERVED_SERVICE_BOUND_V1, pid_generation_v1, pid_slot_v1};
use completion::{CompletionQuery, CompletionState, CompletionStore, ExecutionPresence};
use spin::Mutex;

const _: () = assert!(super::core_geometry::MAX_CORE == 1);
const SLOTS: usize = 32;
#[derive(Default, Copy, Clone)]
struct Slot {
    generation: u16,
    rights: u32,
    active: bool,
    awaiting_reap: bool,
}
struct State {
    secret: [u8; 32],
    slots: [Slot; SLOTS],
    completions: CompletionStore<u16>,
    endpoints: [notify::Endpoint; SLOTS],
    /// The first unit has taken its root capability.
    handed_over: bool,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);

#[unsafe(no_mangle)]
pub extern "C" fn kernel_entry(a: u64, b: u64, c: u64, d: u64) -> bool {
    let mut state = STATE.lock();
    if state.is_some() || (a | b | c | d) == 0 {
        return false;
    }
    let mut secret = [0; 32];
    for (dst, word) in secret.chunks_exact_mut(8).zip([a, b, c, d]) {
        dst.copy_from_slice(&word.to_le_bytes());
    }
    *state = Some(State {
        secret,
        slots: [Slot::default(); SLOTS],
        completions: CompletionStore::new(),
        endpoints: [notify::Endpoint::FREE; SLOTS],
        handed_over: false,
    });
    true
}

impl State {
    fn slot(&self, pid: u32) -> Option<&Slot> {
        if !abi::proc::is_dynamic_pid_v1(pid) {
            return None;
        }
        let slot = self
            .slots
            .get(pid_slot_v1(pid).checked_sub(PID_RESERVED_SERVICE_BOUND_V1)?)?;
        (slot.active && u32::from(slot.generation) == pid_generation_v1(pid)).then_some(slot)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn domain_grant(pid: u32) -> u64 {
    let state = STATE.lock();
    let Some(s) = state.as_ref() else { return 0 };
    let Some(slot) = s.slot(pid) else { return 0 };
    auth::sign_capability_v3(
        &s.secret,
        pid,
        slot.rights,
        slot.generation,
        0,
        0,
        u64::from(pid),
    )
}

#[unsafe(no_mangle)]
pub extern "C" fn domain_authorized(pid: u32, required: u32, token: u64) -> bool {
    let state = STATE.lock();
    let Some(s) = state.as_ref() else {
        return false;
    };
    let Some(slot) = s.slot(pid) else {
        return false;
    };
    slot.rights & required == required
        && auth::verify_capability_v3(
            &s.secret,
            pid,
            slot.rights,
            slot.generation,
            0,
            0,
            u64::from(pid),
            token,
        )
}

#[unsafe(no_mangle)]
pub extern "C" fn domain_complete(pid: u32, outcome: u16) -> bool {
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else {
        return false;
    };
    if s.slot(pid).is_none() {
        return false;
    }
    let Some(reservation) = s.completions.reserve(pid, outcome) else {
        return false;
    };
    let slot = &mut s.slots[pid_slot_v1(pid) - PID_RESERVED_SERVICE_BOUND_V1];
    slot.active = false;
    slot.awaiting_reap = true;
    // The ended domain can neither signal nor be signalled again, and its
    // mailbox is closed before the slot can go to a next generation.
    notify::retire(s, pid);
    s.completions.commit(reservation)
}

/// The supervisor consumes the exact PID's outcome once, before its slot is reused.
#[unsafe(no_mangle)]
pub extern "C" fn domain_reap(pid: u32) -> i32 {
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else {
        return -(abi::errno::ENOENT as i32);
    };
    let presence = if s.slot(pid).is_some() {
        ExecutionPresence::Live
    } else {
        ExecutionPresence::Ended
    };
    match completion::query_completion(|| s.completions.observe(pid), || Some(presence)) {
        CompletionQuery::Completed(_) => {
            let CompletionState::Committed(value) = s.completions.read(pid, true) else {
                unreachable!()
            };
            s.slots[pid_slot_v1(pid) - PID_RESERVED_SERVICE_BOUND_V1].awaiting_reap = false;
            i32::from(value)
        }
        // The native wait answers the same states the same way: a status
        // that is not there (never published, or already taken) is -ENOENT.
        CompletionQuery::Pending | CompletionQuery::Unavailable => -(abi::errno::EAGAIN as i32),
        CompletionQuery::Absent => -(abi::errno::ENOENT as i32),
    }
}
