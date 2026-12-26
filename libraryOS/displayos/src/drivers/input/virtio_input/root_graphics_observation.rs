//! Read-only observation from Diagnostics, bound to the graphics record
//! parsed from this Display image's own sealed BootInfo.
use abi::graphics_bootinfo::GraphicsTransportEntryV1;
use abi::klog2::KlogRootGraphicsDisplayInfoV1;
use core::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "none")]
use libos_common::{cap::Perm, root_graphics_observation as wire};
#[cfg(target_os = "none")]
use spin::Mutex;

// A pager upcall interrupts the reader. Its recovery cannot take EXPECTED,
// which the interrupted reader owns while inspecting and publishing the record.
#[cfg(target_os = "none")]
static OBSERVER_CAP: Mutex<Option<libos_common::cap::Capability>> = Mutex::new(None);
#[cfg(target_os = "none")]
static READING: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "none")]
static EXPECTED: Mutex<Option<(u64, GraphicsTransportEntryV1)>> = Mutex::new(None);

#[cfg(target_os = "none")]
pub(super) fn bind(
    boot: &libos_common::bootinfo::BootInfo,
    pid: u32,
    gpu: GraphicsTransportEntryV1,
) {
    let Ok(Some((grant, caps))) =
        (unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DISPLAY) })
    else {
        return;
    };
    let Some(observer) = caps.get(1) else {
        return;
    };
    let page = libos_common::input_target_window::BASE + 4096;
    // The target's existing cap is read-only. A failed map leaves nothing to observe.
    if kagiroi_compat_rt::exo_page_map_rootless(observer, page, Perm::R).is_ok() {
        *OBSERVER_CAP.lock() = Some(*observer);
        *EXPECTED.lock() = Some((grant.generation, gpu));
    }
}

#[cfg(target_os = "none")]
pub(super) fn emit_if_ready() {
    let mut expected = EXPECTED.lock();
    if expected.is_none() {
        return;
    }
    // Keep the original grant available to the pager only during this read.
    let page = libos_common::input_target_window::BASE + 4096;
    READING.store(true, Ordering::Release);
    let record = unsafe { wire::read(page) };
    READING.store(false, Ordering::Release);
    if let Some(record) = record {
        emit_pending(
            &mut expected,
            &record,
            crate::trace::klog2::emit_root_graphics_observation,
        );
    }
}

/// Retry one missing user-read translation during an actual observation. The
/// Kernel permits only the exact previously granted resource at this address.
#[cfg(target_os = "none")]
pub(crate) fn recover_observer_read(addr: u64, code: u64) -> bool {
    let page = (libos_common::input_target_window::BASE + 4096) as u64;
    if !take_missing_read(&READING, page, addr, code) {
        return false;
    }
    let Some(cap) = OBSERVER_CAP.try_lock().and_then(|slot| *slot) else {
        return false;
    };
    let restored = kagiroi_compat_rt::exo_page_map_rootless(&cap, page as usize, Perm::R).is_ok();
    crate::serial_println!(
        "[DISPLAY][GRAPHICS_OBSERVER] read_mapping_restored={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
        restored
    );
    restored
}

fn take_missing_read(reading: &AtomicBool, page: u64, addr: u64, code: u64) -> bool {
    // USER alone is a missing read translation. Writes, permission and
    // instruction faults must keep going through the normal fault path.
    code == 4
        && addr
            .checked_sub(page)
            .is_some_and(libos_common::root_graphics_observation::is_record_offset)
        && reading.swap(false, Ordering::AcqRel)
}

fn emit_pending(
    expected: &mut Option<(u64, GraphicsTransportEntryV1)>,
    record: &KlogRootGraphicsDisplayInfoV1,
    publish: impl FnOnce(&KlogRootGraphicsDisplayInfoV1) -> bool,
) {
    if let Some((generation, gpu)) = expected
        && record.generation == *generation
        && record.endpoint == gpu.endpoint
        && record.endpoint_resource == gpu.endpoint_resource
        && record.endpoint_generation == gpu.endpoint_incarnation
        && publish(record)
    {
        *expected = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::proof::Digest256;

    #[test]
    fn pager_only_recovers_one_missing_read_from_the_active_observer_page() {
        let reading = AtomicBool::new(true);
        let page = 0x9000;
        for (addr, code) in [
            (page, 4),
            (page - 1, 4),
            (page + 4096, 4),
            (page + 2880, 0),
            (page + 2880, 5),
            (page + 2880, 6),
            (page + 2880, 20),
        ] {
            assert!(!take_missing_read(&reading, page, addr, code));
        }
        assert!(take_missing_read(&reading, page, page + 2880, 4));
        assert!(!take_missing_read(&reading, page, page + 2880, 4));
    }

    #[test]
    fn root_graphics_pending_is_consumed_only_by_its_first_successful_ring_append() {
        let gpu = GraphicsTransportEntryV1 {
            endpoint: 40,
            endpoint_resource: 19,
            endpoint_incarnation: 20,
            ..Default::default()
        };
        let mut pending = Some((7, gpu));
        let record = KlogRootGraphicsDisplayInfoV1 {
            generation: 7,
            identity: Digest256([1; 32]),
            nonce: 4,
            backend_incarnation: 3,
            endpoint: 40,
            endpoint_resource: 19,
            endpoint_generation: 20,
            mapping_generation: 21,
            address_incarnation: 22,
            enabled_scanouts: 1,
            response_digest: Digest256([2; 32]),
            activation_commit_digest: Digest256([3; 32]),
        };
        for foreign in [
            KlogRootGraphicsDisplayInfoV1 {
                generation: 6,
                ..record
            },
            KlogRootGraphicsDisplayInfoV1 {
                endpoint_resource: 41,
                ..record
            },
            KlogRootGraphicsDisplayInfoV1 {
                endpoint_generation: 21,
                ..record
            },
        ] {
            emit_pending(&mut pending, &foreign, |_| panic!("foreign observation"));
        }
        emit_pending(&mut pending, &record, |_| false);
        assert!(pending.is_some(), "the ring was unavailable");
        emit_pending(&mut pending, &record, |observed| observed == &record);
        assert!(pending.is_none());
        emit_pending(&mut pending, &record, |_| panic!("duplicate observation"));
    }
}
