//! The first execution unit and the creation of every other one (browser
//! target).
//!
//! Before anything else runs the kernel issues one unit: the reserved
//! OrchestratorOS PID in generation zero, holding the root capability of its
//! own environment (`ENV_ROOT` of its PID with `ENV_ROOT_CAPABILITY_RIGHTS_V1`).
//! That is the identity, the resource and the rights the native boot issues
//! to its first process, signed by the same `cap/auth_core`. The capability
//! is handed over once. From then on a unit is created, and a notification
//! right bound, only for a caller that presents it: the host that creates
//! the workers chooses neither who runs nor with which rights.
use super::{PID_INDEX_BITS_V1, PID_RESERVED_SERVICE_BOUND_V1, STATE, Slot, State, auth, pid};
use abi::capability::ResId;
use abi::proc::{ENV_ROOT_CAPABILITY_RIGHTS_V1, ENV_ROOT_RESOURCE_TYPE};

/// The first unit: OrchestratorOS, as on the native targets.
pub(super) const FIRST_UNIT: u32 = 1;
const _: () = assert!(
    abi::proc::exact_pid_identity_is_valid_v1(FIRST_UNIT)
        && !abi::proc::is_dynamic_pid_v1(FIRST_UNIT)
);
/// The generation of the root resource in this boot.
const ROOT_GENERATION: u16 = 1;
/// What a unit can be created with: run, reply to its service's requests,
/// and use the network device. A creation asking for nothing or for anything
/// else is refused.
const UNIT_RIGHTS: u32 = 1 | 2 | 8;

fn root_resource() -> Option<ResId> {
    ResId::try_make(ENV_ROOT_RESOURCE_TYPE, FIRST_UNIT)
}

fn root_mac(state: &State) -> Option<u64> {
    Some(auth::sign_capability_v3(
        &state.secret,
        root_resource()?.0,
        ENV_ROOT_CAPABILITY_RIGHTS_V1,
        ROOT_GENERATION,
        0,
        0,
        u64::from(FIRST_UNIT),
    ))
}

/// Whether the caller is the first unit presenting its root capability.
pub(super) fn holds_root(state: &State, unit: u32, resource: u32, rights: u32, mac: u64) -> bool {
    unit == FIRST_UNIT
        && state.handed_over
        && root_resource().is_some_and(|root| root.0 == resource)
        && rights == ENV_ROOT_CAPABILITY_RIGHTS_V1
        && auth::verify_capability_v3(
            &state.secret,
            resource,
            rights,
            ROOT_GENERATION,
            0,
            0,
            u64::from(FIRST_UNIT),
            mac,
        )
}

/// The PID of the first unit; zero before the kernel has booted.
#[unsafe(no_mangle)]
pub extern "C" fn first_unit() -> u32 {
    if STATE.lock().is_some() {
        FIRST_UNIT
    } else {
        0
    }
}

/// The root capability's resource (high half) and rights (low half). Both
/// are names, not authority: the MAC is what `handover_take` gives once.
#[unsafe(no_mangle)]
pub extern "C" fn first_unit_root() -> u64 {
    if STATE.lock().is_none() {
        return 0;
    }
    root_resource().map_or(0, |root| {
        (u64::from(root.0) << 32) | u64::from(ENV_ROOT_CAPABILITY_RIGHTS_V1)
    })
}

/// Hands the root capability to the first unit. Once: a second take, by
/// anyone, gets zero.
#[unsafe(no_mangle)]
pub extern "C" fn handover_take() -> u64 {
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else { return 0 };
    if s.handed_over {
        return 0;
    }
    let Some(mac) = root_mac(s) else { return 0 };
    s.handed_over = true;
    mac
}

/// Creates a unit with `rights` for the holder of the root capability.
/// Returns its PID; zero when the caller does not hold the capability, the
/// rights are none or unknown, or no slot is free.
#[unsafe(no_mangle)]
pub extern "C" fn unit_create(
    creator: u32,
    resource: u32,
    root_rights: u32,
    mac: u64,
    rights: u32,
) -> u32 {
    let mut state = STATE.lock();
    let Some(s) = state.as_mut() else { return 0 };
    if !holds_root(s, creator, resource, root_rights, mac)
        || rights == 0
        || rights & !UNIT_RIGHTS != 0
    {
        return 0;
    }
    for (i, slot) in s.slots.iter_mut().enumerate() {
        if slot.active || slot.awaiting_reap {
            continue;
        }
        let Some(generation) = pid::next_pid_generation(slot.generation) else {
            continue;
        };
        *slot = Slot {
            generation,
            rights,
            active: true,
            awaiting_reap: false,
        };
        return ((generation as u32) << PID_INDEX_BITS_V1)
            | ((PID_RESERVED_SERVICE_BOUND_V1 + i) as u32);
    }
    0
}

/// How many units are live. Every one of them was created for the first unit.
#[unsafe(no_mangle)]
pub extern "C" fn units_live() -> u32 {
    STATE.lock().as_ref().map_or(0, |s| {
        s.slots.iter().filter(|slot| slot.active).count() as u32
    })
}
