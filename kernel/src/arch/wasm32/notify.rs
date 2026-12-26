//! Notification endpoints of the browser execution domains.
//!
//! A notification tells its receiver to look at shared state again; it
//! carries no data and may be repeated. The kernel decides only whether one
//! may be delivered: the capability must be the one minted for this sender
//! and receiver (`cap/auth_core`), both must be the live generation of their
//! slot (`proc/pid_generation_core`), and the receiver's mailbox must still
//! be the one claimed for its full PID (`sched/notification_wake_core`).
//! What a notification means, and how often a reply is adopted, is the
//! receiver's own protocol.
use super::notification_wake_core::{NotificationPublicationV1, NotificationWakeSlotV1};
use super::timer_wake_core::WakePublicationV1;
use super::{PID_RESERVED_SERVICE_BOUND_V1, SLOTS, STATE, State, auth, pid_slot_v1};
use abi::capability::{EVENT_TX_RESOURCE_TYPE_V1, ResId, Rights};

/// As the native EventTx resource: the slot index below the generation.
const INDEX_BITS: u32 = 12;
const INDEX_MASK: u32 = (1 << INDEX_BITS) - 1;

/// One sender's right to notify one receiver. Indexed by the sender's slot.
#[derive(Copy, Clone)]
pub(super) struct Endpoint {
    sender: u32,
    receiver: u32,
    accepted: u32,
}

impl Endpoint {
    pub(super) const FREE: Self = Self {
        sender: 0,
        receiver: 0,
        accepted: 0,
    };
}

/// One mailbox for each slot, claimed by the full PID that receives there.
static MAILBOXES: [NotificationWakeSlotV1; SLOTS] =
    [const { NotificationWakeSlotV1::new() }; SLOTS];

fn index(pid: u32) -> Option<usize> {
    pid_slot_v1(pid)
        .checked_sub(PID_RESERVED_SERVICE_BOUND_V1)
        .filter(|index| *index < SLOTS)
}

fn resource(index: usize, generation: u16) -> Option<ResId> {
    ResId::try_make(
        EVENT_TX_RESOURCE_TYPE_V1,
        (u32::from(generation) << INDEX_BITS) | index as u32,
    )
}

/// The capability names both ends: neither can be exchanged for another.
fn binding(receiver: u32, sender: u32) -> u64 {
    (u64::from(receiver) << 32) | u64::from(sender)
}

/// The domain `pid` has ended: its endpoints go, and its mailbox is retired
/// so that nothing recorded for it can reach the next owner of the slot.
pub(super) fn retire(state: &mut State, pid: u32) {
    for endpoint in &mut state.endpoints {
        if endpoint.sender == pid || endpoint.receiver == pid {
            *endpoint = Endpoint::FREE;
        }
    }
    if let Some(mailbox) = index(pid).map(|index| &MAILBOXES[index]) {
        if mailbox.owner() == pid {
            mailbox.begin_close();
            // Every pin is taken and dropped inside one export, under STATE.
            mailbox.retire_closed_infallible();
        }
    }
}

/// Lets `sender` notify `receiver`, for the holder of the root capability
/// (`handover`): granting a right is the creator's request, never the
/// host's. Returns the capability's MAC for the resource
/// `notify_resource(sender)` and the right `W`; zero when refused.
#[unsafe(no_mangle)]
pub extern "C" fn notify_bind(
    creator: u32,
    root_resource: u32,
    root_rights: u32,
    root_mac: u64,
    receiver: u32,
    sender: u32,
) -> u64 {
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else { return 0 };
    if !super::handover::holds_root(s, creator, root_resource, root_rights, root_mac)
        || receiver == sender
        || s.slot(receiver).is_none()
    {
        return 0;
    }
    let Some(generation) = s.slot(sender).map(|slot| slot.generation) else {
        return 0;
    };
    let (Some(at), Some(mailbox)) = (index(sender), index(receiver)) else {
        return 0;
    };
    let Some(res) = resource(at, generation) else {
        return 0;
    };
    let mailbox = &MAILBOXES[mailbox];
    if mailbox.owner() != receiver && mailbox.claim(receiver).is_err() {
        return 0;
    }
    s.endpoints[at] = Endpoint {
        sender,
        receiver,
        accepted: 0,
    };
    auth::sign_capability_v3(
        &s.secret,
        res.0,
        Rights::W.bits(),
        generation,
        0,
        0,
        binding(receiver, sender),
    )
}

/// The resource of the endpoint `sender` holds; zero when it holds none.
#[unsafe(no_mangle)]
pub extern "C" fn notify_resource(sender: u32) -> u32 {
    let state = STATE.lock();
    let Some(s) = state.as_ref() else { return 0 };
    let Some(slot) = s.slot(sender) else { return 0 };
    index(sender)
        .filter(|at| s.endpoints[*at].sender == sender)
        .and_then(|at| resource(at, slot.generation))
        .map_or(0, |res| res.0)
}

/// `sender` presents a capability to notify its receiver. Zero when the
/// notification was recorded for the receiver; a negative errno otherwise,
/// and then nothing of the receiver has changed.
#[unsafe(no_mangle)]
pub extern "C" fn notify_signal(sender: u32, res_id: u32, rights: u32, mac: u64) -> i32 {
    const EPERM: i32 = -(abi::errno::EPERM as i32);
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else {
        return EPERM;
    };
    let res = ResId(res_id);
    let at = (res.payload() & INDEX_MASK) as usize;
    let generation = res.payload() >> INDEX_BITS;
    // The caller must be the live generation of the slot the resource names,
    // and hold the endpoint: a capability does not travel between domains.
    let Some(slot) = s.slot(sender).copied() else {
        return EPERM;
    };
    if index(sender) != Some(at) || u32::from(slot.generation) != generation {
        return EPERM;
    }
    let endpoint = s.endpoints[at];
    if endpoint.sender != sender
        || !auth::verify_capability_v3(
            &s.secret,
            res_id,
            rights,
            slot.generation,
            0,
            0,
            binding(endpoint.receiver, sender),
            mac,
        )
    {
        return EPERM;
    }
    if res.ty() != EVENT_TX_RESOURCE_TYPE_V1 {
        return -(abi::errno::EINVAL as i32);
    }
    if rights & Rights::W.bits() == 0 || s.slot(endpoint.receiver).is_none() {
        return EPERM;
    }
    let Some(mailbox) = index(endpoint.receiver) else {
        return EPERM;
    };
    if MAILBOXES[mailbox].record(endpoint.receiver).is_err() {
        return EPERM;
    }
    s.endpoints[at].accepted = s.endpoints[at].accepted.saturating_add(1);
    0
}

/// The receiver takes up what was recorded for it since it last looked.
/// Returns how many notifications that acknowledges; zero when none.
#[unsafe(no_mangle)]
pub extern "C" fn notify_take(receiver: u32) -> u32 {
    let state = STATE.lock();
    let Some(s) = state.as_ref() else { return 0 };
    if s.slot(receiver).is_none() {
        return 0;
    }
    let Some(mailbox) = index(receiver).map(|index| &MAILBOXES[index]) else {
        return 0;
    };
    let Ok(pin) = mailbox.pin(receiver) else {
        return 0;
    };
    let report = pin.publish_observed(None, true, |_| true, |_| WakePublicationV1::Queued);
    match report.outcome {
        NotificationPublicationV1::Wake(_) => {
            u32::try_from(report.acknowledged).unwrap_or(u32::MAX)
        }
        _ => 0,
    }
}

/// How many notifications the kernel has recorded from `sender` through the
/// endpoint it holds now. Observation only.
#[unsafe(no_mangle)]
pub extern "C" fn notify_accepted(sender: u32) -> u32 {
    let state = STATE.lock();
    let Some(s) = state.as_ref() else { return 0 };
    if s.slot(sender).is_none() {
        return 0;
    }
    index(sender)
        .map(|at| s.endpoints[at])
        .filter(|endpoint| endpoint.sender == sender)
        .map_or(0, |endpoint| endpoint.accepted)
}
