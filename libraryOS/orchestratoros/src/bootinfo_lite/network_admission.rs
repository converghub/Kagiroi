//! Root delegation of the NetworkOS v1 admission doorbell.
//!
//! NetworkOS publishes one wake-only EventTx in every served slot's response
//! ring trailer and grants it to the Root (see linux_compat
//! `net::socket::admission`). The Root is the only party that knows every
//! native socket client before it runs, so it delegates the doorbell:
//! - a dynamic APP_SLOT client receives it in its spawn grant plan, and its
//!   spawn is refused while NetworkOS has not published it;
//! - a reserved boot service (DisplayOS) may be created before NetworkOS ran.
//!   Its delegation is deferred, performed by the Root loop once NetworkOS has
//!   published, and followed by one signal so headers published meanwhile
//!   are observed. A NetworkOS failure never blocks that service's creation.
//!
//! Only a doorbell owned by and targeted at NetworkOS is delegated; reading the
//! trailer grants nothing by itself.

use alloc::vec::Vec;
use libos_common::cap::Capability;
use spin::Mutex;

/// Read-only Root view of slot 0's second response-ring page. Outside the
/// Root heap/mmap span; the other 0x3_3f00_xxxx pages are GPU parent views.
const VIEW_UVA: usize = 0x0000_0003_3f00_8000;

struct AdmissionState {
    ring_base: Option<usize>,
    deferred: Vec<u32>,
    notify: Option<Capability>,
}

static STATE: Mutex<AdmissionState> = Mutex::new(AdmissionState {
    ring_base: None,
    deferred: Vec::new(),
    notify: None,
});

/// The Root's own wake-only EventTx for NetworkOS (user-approved, 2026-11-14).
/// NetworkOS signals it after publishing the admission doorbell, so a Root
/// that waits only for events still runs `service()` for deferred clients.
pub(crate) fn notify() -> libos_common::Result<Capability> {
    notify_with(|cap| {
        libos_common::eventtx::event_create(
            cap,
            NOTIFY_RATE,
            NOTIFY_BURST,
            libos_common::spawn_policy::ORCHESTRATOROS_PID,
        )
    })
}

/// One publication per served slot and per NetworkOS start.
const NOTIFY_RATE: u32 = 1;
const NOTIFY_BURST: u32 = abi::net::NET_XCHAN_V1_SLOT_COUNT as u32;

fn notify_with(
    create: impl FnOnce(&mut Capability) -> libos_common::Result<()>,
) -> libos_common::Result<Capability> {
    let mut state = STATE.lock();
    if let Some(cap) = state.notify {
        return Ok(cap);
    }
    let mut cap = Capability::default();
    create(&mut cap)?;
    state.notify = Some(cap);
    Ok(cap)
}

fn network_owned(owner_pid: u32, target_pid: u32) -> bool {
    owner_pid == target_pid
        && owner_pid & abi::proc::PID_SLOT_MASK_V1 == libos_common::spawn_policy::NETWORKOS_PID
}

/// The published admission doorbell, if it is NetworkOS-owned and the Root
/// holds it. `None` while NetworkOS has not published.
pub(crate) fn current() -> Option<Capability> {
    let base = {
        let mut state = STATE.lock();
        match state.ring_base {
            Some(base) => base,
            None => {
                let caps =
                    super::native_net_socket_slot_caps(abi::net::NET_XCHAN_V1_SLOT_NETWORK).ok()?;
                let base = kagiroi_compat_rt::net_socket::map_admission_view_v1(&caps[3], VIEW_UVA)
                    .ok()?;
                state.ring_base = Some(base);
                base
            }
        }
    };
    current_with(
        || kagiroi_compat_rt::net_socket::read_admission_doorbell_v1(base),
        |cap| {
            libos_common::eventtx::event_observe(cap)
                .map(|reply| (reply.stats.owner_pid, reply.stats.target_pid))
        },
    )
}

fn current_with(
    read: impl FnOnce() -> libos_common::Result<Option<Capability>>,
    owner: impl FnOnce(&Capability) -> libos_common::Result<(u32, u32)>,
) -> Option<Capability> {
    let cap = read().ok()??;
    let (owner_pid, target_pid) = owner(&cap).ok()?;
    network_owned(owner_pid, target_pid).then_some(cap)
}

/// Records a reserved socket client created before the doorbell existed.
pub(crate) fn defer(pid: u32) {
    let mut state = STATE.lock();
    if !state.deferred.contains(&pid) {
        state.deferred.push(pid);
    }
}

/// Root loop step: delegate to deferred clients, then wake NetworkOS once.
pub(crate) fn service() {
    let pending = !STATE.lock().deferred.is_empty();
    if !pending {
        return;
    }
    let Some(cap) = current() else {
        return;
    };
    let deferred = core::mem::take(&mut STATE.lock().deferred);
    service_with(
        cap,
        deferred,
        |pid, cap| {
            kagiroi_compat_rt::sys_exo_grant(
                pid,
                cap as *const Capability,
                abi::capability::CapabilityDomain::PID,
            )
        },
        libos_common::eventtx::event_signal,
    );
}

fn service_with(
    cap: Capability,
    deferred: Vec<u32>,
    mut grant: impl FnMut(u32, &Capability) -> libos_common::Result<()>,
    signal: impl FnOnce(&Capability) -> libos_common::Result<()>,
) -> usize {
    let mut delegated = 0;
    for pid in deferred {
        match grant(pid, &cap) {
            Ok(()) => delegated += 1,
            // A client that already exited has nothing to wake.
            Err(err) => {
                crate::serial::serial_println!(
                    "[ORCH][NET] admission delegation refused pid={} err={:?} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
                    pid,
                    err
                );
            }
        }
    }
    if delegated != 0 {
        // Headers published before the delegation had no wake of their own.
        let _ = signal(&cap);
    }
    delegated
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use libos_common::Error;

    const DOORBELL: Capability = Capability {
        res_id: (abi::capability::EVENT_TX_RESOURCE_TYPE_V1 as u32) << 28 | 0x31,
        rights: 0xF,
        mac: 0x77,
    };
    const NETWORK: u32 = libos_common::spawn_policy::NETWORKOS_PID;

    #[test]
    fn only_a_network_owned_self_targeted_doorbell_is_current() {
        let read = || Ok(Some(DOORBELL));
        assert_eq!(
            current_with(read, |_| Ok((NETWORK, NETWORK))),
            Some(DOORBELL)
        );
        let next_generation = NETWORK | (1 << abi::proc::PID_INDEX_BITS_V1);
        assert_eq!(
            current_with(read, |_| Ok((next_generation, next_generation))),
            Some(DOORBELL)
        );
        let display = libos_common::spawn_policy::DISPLAYOS_PID;
        assert_eq!(current_with(read, |_| Ok((display, display))), None);
        assert_eq!(current_with(read, |_| Ok((NETWORK, display))), None);
        assert_eq!(current_with(read, |_| Err(Error::PermissionDenied)), None);
        assert_eq!(current_with(|| Ok(None), |_| panic!("unpublished")), None);
        assert_eq!(
            current_with(|| Err(Error::IOError), |_| panic!("corrupt")),
            None
        );
    }

    #[test]
    fn root_notify_is_created_once() {
        STATE.lock().notify = None;
        assert_eq!(notify_with(|_| Err(Error::IOError)), Err(Error::IOError));
        assert_eq!(STATE.lock().notify, None);
        assert_eq!(
            notify_with(|cap| {
                *cap = DOORBELL;
                Ok(())
            }),
            Ok(DOORBELL)
        );
        assert_eq!(notify_with(|_| panic!("created once")), Ok(DOORBELL));
        STATE.lock().notify = None;
    }

    #[test]
    fn deferred_clients_are_delegated_then_network_is_woken_once() {
        let mut granted = Vec::new();
        let mut signals = 0;
        let delegated = service_with(
            DOORBELL,
            vec![7, 9],
            |pid, cap| {
                assert_eq!(*cap, DOORBELL);
                granted.push(pid);
                if pid == 9 {
                    Err(Error::NotFound)
                } else {
                    Ok(())
                }
            },
            |cap| {
                assert_eq!(*cap, DOORBELL);
                signals += 1;
                Ok(())
            },
        );
        assert_eq!((delegated, granted, signals), (1, vec![7, 9], 1));
        assert_eq!(
            service_with(
                DOORBELL,
                vec![9],
                |_, _| Err(Error::NotFound),
                |_| { panic!("no delegation, no wake") }
            ),
            0
        );
    }
}
