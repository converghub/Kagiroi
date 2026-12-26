//! v1 admission doorbell: the bootstrap wake of a native client.
//!
//! NetworkOS learns a native client only by finding its request header, and it
//! publishes that client's request doorbell only then. Before that a client has
//! no capability that wakes NetworkOS. NetworkOS therefore owns one wake-only
//! EventTx, grants it to the Root and publishes it in the trailer of every
//! response ring it serves. The Root delegates it to native socket clients; a
//! client signals it after publishing its request header and when it enqueues
//! while its request doorbell is still unpublished.
//!
//! Publication grants no authority: signalling needs the delegated capability.
//! A client whose delegation is still pending records the refusal and relies on
//! the Root, which signals once after the delegation it performs.

use super::{NETWORKOS_PID, pack_cap, unpack_optional_cap_v1, v1_dsb_sy};
use abi::net::{NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET, NetSockAdmissionDoorbellV1};
#[cfg(any(target_arch = "aarch64", test))]
use core::mem::size_of;
use core::sync::atomic::{AtomicU64, Ordering};
use libos_common::cap::Capability;
use libos_common::{Error, Result};
use spin::Mutex;

/// The one admission doorbell of this NetworkOS instance.
static ADMISSION_DOORBELL_V1: Mutex<Option<Capability>> = Mutex::new(None);
/// Client-side wake attempts refused before the Root delegated the capability.
static ADMISSION_WAKE_REFUSED_V1: AtomicU64 = AtomicU64::new(0);

fn trailer(resp_base: usize) -> *mut NetSockAdmissionDoorbellV1 {
    (resp_base + NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET) as *mut NetSockAdmissionDoorbellV1
}

fn trailer_cache_maint(resp_base: usize, op: u32) {
    // Peers map the ring in different address spaces (see the header path).
    #[cfg(target_arch = "aarch64")]
    super::maybe_cache_maint_v1_range(
        resp_base,
        NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET,
        size_of::<NetSockAdmissionDoorbellV1>(),
        op,
    );
    #[cfg(not(target_arch = "aarch64"))]
    let _ = (resp_base, op);
    v1_dsb_sy();
}

/// Writes `cap` into the response ring trailer; `ready` is published last.
pub(crate) fn publish_admission_doorbell_v1(resp_base: usize, cap: &Capability) {
    let record = trailer(resp_base);
    let (packed, mac) = pack_cap(cap);
    unsafe {
        (*record).ready.store(0, Ordering::Release);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*record).packed), packed);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*record).mac), mac);
        (*record).ready.store(1, Ordering::Release);
    }
    trailer_cache_maint(resp_base, abi::cache::CACHE_MAINT_FLUSH_INVALIDATE);
}

/// Reads the published admission doorbell. `Ok(None)`: not published yet.
pub fn read_admission_doorbell_v1(resp_base: usize) -> Result<Option<Capability>> {
    trailer_cache_maint(resp_base, abi::cache::CACHE_MAINT_INVALIDATE);
    let record = trailer(resp_base);
    let ready = unsafe { (*record).ready.load(Ordering::Acquire) };
    let (packed, mac) = unsafe {
        (
            core::ptr::read_volatile(core::ptr::addr_of!((*record).packed)),
            core::ptr::read_volatile(core::ptr::addr_of!((*record).mac)),
        )
    };
    let cap = unpack_optional_cap_v1(ready, packed, mac)?;
    if cap.is_some_and(|cap| {
        cap.res_id >> 28 != u32::from(abi::capability::EVENT_TX_RESOURCE_TYPE_V1)
    }) {
        return Err(Error::IOError);
    }
    Ok(cap)
}

/// Root side: map the response-ring page holding the trailer read-only, with
/// the ring's memory attributes, at `view_uva`. Returns the ring base address
/// to pass to `read_admission_doorbell_v1` (the trailer is in the 2nd page).
pub fn map_admission_view_v1(resp_page1: &Capability, view_uva: usize) -> Result<usize> {
    let ring = super::v1_ring_perm();
    let perm = if ring.contains(libos_common::cap::Perm::UC) {
        libos_common::cap::Perm::R | libos_common::cap::Perm::UC
    } else {
        libos_common::cap::Perm::R
    };
    crate::exo_page_map_rootless(resp_page1, view_uva, perm)?;
    view_uva
        .checked_sub(super::PAGE_SIZE)
        .ok_or(Error::InvalidArgument)
}

/// NetworkOS side: create the instance's admission doorbell once and grant it
/// to the Root, which alone delegates it to native socket clients.
pub(crate) fn network_admission_doorbell_v1() -> Result<Capability> {
    network_admission_doorbell_with(
        |cap| {
            let cfg = libos_common::kxps_generated::CH_DISPLAY_TO_NETWORK;
            libos_common::eventtx::event_create(
                cap,
                cfg.doorbell_rate,
                cfg.doorbell_burst,
                NETWORKOS_PID,
            )
        },
        |cap| super::grant_v1_notification_to(libos_common::spawn_policy::ORCHESTRATOROS_PID, cap),
    )
}

fn network_admission_doorbell_with(
    create: impl FnOnce(&mut Capability) -> Result<()>,
    grant_root: impl FnOnce(&Capability) -> Result<()>,
) -> Result<Capability> {
    let mut slot = ADMISSION_DOORBELL_V1.lock();
    if let Some(cap) = *slot {
        return Ok(cap);
    }
    let mut cap = Capability::default();
    create(&mut cap)?;
    // Retain only a capability the Root actually holds; a failed grant leaves
    // nothing published and is retried by the next server construction.
    grant_root(&cap)?;
    *slot = Some(cap);
    Ok(cap)
}

/// NetworkOS side, right after a publication: wake the Root through its own
/// wake-only EventTx delivered in this BootInfo (BOOTREC_NET_ADMISSION_NOTIFY_V1),
/// so the Root delegates the doorbell to clients it created before. Absent
/// record: `Ok(false)`; the Root's deferred delegation then stays pending.
pub(crate) fn notify_root_v1(boot_info: *const libos_common::bootinfo::BootInfo) -> Result<bool> {
    let notify = if boot_info.is_null() {
        None
    } else {
        unsafe { (*boot_info).net_admission_notify() }
    };
    notify_root_with(notify, |cap| libos_common::eventtx::event_signal(cap))
}

fn notify_root_with(
    notify: Option<Capability>,
    signal: impl FnOnce(&Capability) -> Result<()>,
) -> Result<bool> {
    let Some(cap) = notify else {
        return Ok(false);
    };
    if cap.mac == 0 || cap.res_id >> 28 != u32::from(abi::capability::EVENT_TX_RESOURCE_TYPE_V1) {
        return Err(Error::IOError);
    }
    signal(&cap).map(|()| true)
}

/// Client side: wake NetworkOS through the published admission doorbell.
/// `Ok(false)`: not published, or this client's delegation is still pending
/// (the Root signals once after delegating). Other errors are corruption.
pub(crate) fn wake_network_admission_v1(resp_base: usize) -> Result<bool> {
    wake_network_admission_with(resp_base, |cap| libos_common::eventtx::event_signal(cap))
}

fn wake_network_admission_with(
    resp_base: usize,
    signal: impl FnOnce(&Capability) -> Result<()>,
) -> Result<bool> {
    let Some(cap) = read_admission_doorbell_v1(resp_base)? else {
        return Ok(false);
    };
    match signal(&cap) {
        Ok(()) => Ok(true),
        Err(Error::PermissionDenied) | Err(Error::NotFound) => {
            ADMISSION_WAKE_REFUSED_V1.fetch_add(1, Ordering::Relaxed);
            Ok(false)
        }
        Err(err) => Err(err),
    }
}

pub fn admission_wake_refused_count_v1() -> u64 {
    ADMISSION_WAKE_REFUSED_V1.load(Ordering::Relaxed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const EVENT: Capability = Capability {
        res_id: (abi::capability::EVENT_TX_RESOURCE_TYPE_V1 as u32) << 28 | 0x42,
        rights: 0xF,
        mac: 0x5eed,
    };

    fn ring() -> alloc::vec::Vec<u64> {
        vec![0u64; abi::net::NET_XCHAN_V1_PAGES_PER_RING * 4096 / 8]
    }

    #[test]
    fn admission_trailer_sits_between_the_last_entry_and_the_tail_canary() {
        assert_eq!(NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET, 8160);
        assert_eq!(size_of::<NetSockAdmissionDoorbellV1>(), 24);
    }

    #[test]
    fn published_admission_doorbell_round_trips_and_blank_is_not_ready() {
        let mut buf = ring();
        let base = buf.as_mut_ptr() as usize;
        assert_eq!(read_admission_doorbell_v1(base), Ok(None));
        publish_admission_doorbell_v1(base, &EVENT);
        assert_eq!(read_admission_doorbell_v1(base), Ok(Some(EVENT)));
        // The trailer never reaches the tail canary or the entries.
        let words = &buf[..];
        assert_eq!(words[words.len() - 1], 0);
        assert!(
            words[..NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET / 8]
                .iter()
                .all(|w| *w == 0)
        );
    }

    #[test]
    fn non_eventtx_or_torn_admission_record_is_corruption() {
        let mut buf = ring();
        let base = buf.as_mut_ptr() as usize;
        let ram = Capability {
            res_id: 0x42,
            ..EVENT
        };
        publish_admission_doorbell_v1(base, &ram);
        assert_eq!(read_admission_doorbell_v1(base), Err(Error::IOError));
        publish_admission_doorbell_v1(base, &Capability { mac: 0, ..EVENT });
        assert_eq!(read_admission_doorbell_v1(base), Err(Error::IOError));
    }

    #[test]
    fn client_wake_signals_only_a_published_and_delegated_doorbell() {
        let mut buf = ring();
        let base = buf.as_mut_ptr() as usize;
        assert_eq!(
            wake_network_admission_with(base, |_| panic!("nothing published")),
            Ok(false)
        );
        publish_admission_doorbell_v1(base, &EVENT);
        let mut signalled = None;
        assert_eq!(
            wake_network_admission_with(base, |cap| {
                signalled = Some(*cap);
                Ok(())
            }),
            Ok(true)
        );
        assert_eq!(signalled, Some(EVENT));
        let refused = admission_wake_refused_count_v1();
        assert_eq!(
            wake_network_admission_with(base, |_| Err(Error::PermissionDenied)),
            Ok(false)
        );
        assert_eq!(admission_wake_refused_count_v1(), refused + 1);
        assert_eq!(
            wake_network_admission_with(base, |_| Err(Error::IOError)),
            Err(Error::IOError)
        );
    }

    #[test]
    fn root_notify_signals_only_a_delivered_eventtx() {
        assert_eq!(notify_root_with(None, |_| panic!("absent")), Ok(false));
        let mut signalled = None;
        assert_eq!(
            notify_root_with(Some(EVENT), |cap| {
                signalled = Some(*cap);
                Ok(())
            }),
            Ok(true)
        );
        assert_eq!(signalled, Some(EVENT));
        let ram = Capability {
            res_id: 0x42,
            ..EVENT
        };
        assert_eq!(
            notify_root_with(Some(ram), |_| panic!("not an EventTx")),
            Err(Error::IOError)
        );
        assert_eq!(
            notify_root_with(Some(EVENT), |_| Err(Error::PermissionDenied)),
            Err(Error::PermissionDenied)
        );
    }

    #[test]
    fn network_admission_doorbell_is_created_once_and_retained_only_after_root_grant() {
        *ADMISSION_DOORBELL_V1.lock() = None;
        assert_eq!(
            network_admission_doorbell_with(
                |cap| {
                    *cap = EVENT;
                    Ok(())
                },
                |_| Err(Error::PermissionDenied),
            ),
            Err(Error::PermissionDenied)
        );
        assert_eq!(*ADMISSION_DOORBELL_V1.lock(), None);
        let created = network_admission_doorbell_with(
            |cap| {
                *cap = EVENT;
                Ok(())
            },
            |cap| {
                assert_eq!(*cap, EVENT);
                Ok(())
            },
        );
        assert_eq!(created, Ok(EVENT));
        assert_eq!(
            network_admission_doorbell_with(|_| panic!("created once"), |_| panic!("granted once")),
            Ok(EVENT)
        );
        *ADMISSION_DOORBELL_V1.lock() = None;
    }
}
