//! Optional AArch64 service pair. An immutable supervisor on the first
//! stack retains the one StorageOs and LeasePoller. The link fixes both
//! call sites, and xtask checks the ELF loads and every writable symbol
//! before signing. Neither a request nor a disk record supplies a pointer.
use super::{LeasePoller, StorageOs, storage_iteration, storage_safe_wait_loop};
use abi::storage::reader::ResidentTurnV1;
use libos_common::resident;
pub(crate) use libos_common::resident::executing;

#[cfg(all(feature = "reader-restart", debug_assertions))]
pub(crate) fn initial_images() -> Option<[[u8; 32]; 2]> {
    use sha2::{Digest, Sha256};
    unsafe extern "C" {
        static resident_peer_start: u8;
        static resident_peer_end: u8;
    }
    let start = core::ptr::addr_of!(resident_peer_start);
    let end = core::ptr::addr_of!(resident_peer_end);
    let length = end.addr().checked_sub(start.addr())?;
    if resident::executing() != 1
        || start.addr() != 0x0310_0000
        || !(4097..=0x10_0000).contains(&length)
    {
        return None;
    }
    // SAFETY: the primary link's two symbols bound the second immutable
    // RX load, verified byte-for-byte against the companion before signing.
    let text = unsafe { core::slice::from_raw_parts(start, length) };
    Some([resident::text_digest()?, Sha256::digest(text).into()])
}

/// Count admissions before dispatch, including named-file operations and
/// history traffic. A control commits its change only for the following
/// admission, so its own execution is always attributed to the old slot.
#[derive(Default)]
pub(crate) struct Admissions {
    calls: [u64; 2],
    last_seq: u64,
    image: u32,
}

impl Admissions {
    pub(crate) fn record(&mut self, seq: u64) {
        self.image = executing();
        let Some(index) = self.image.checked_sub(1) else {
            storage_safe_wait_loop("unexpected request handler")
        };
        self.last_seq = seq;
        self.calls[index as usize] = self.calls[index as usize].saturating_add(1);
    }

    pub(crate) fn observation(&self) -> Option<ResidentTurnV1> {
        let image = executing();
        if self.image != image {
            return None;
        }
        let pid = kagiroi_rt::process::getpid().ok()?;
        if pid != libos_common::spawn_policy::STORAGEOS_PID {
            return None;
        }
        Some(ResidentTurnV1 {
            pid,
            image,
            request_seq: self.last_seq,
            dispatched: self.calls,
            text_digest: resident::text_digest()?,
        })
    }
}

/// # Safety
/// The arguments are the unique live reborrows from dispatch. Neither
/// image may retain them past this synchronous iteration.
pub unsafe fn turn(owner: *mut (), leases: *mut ()) {
    // SAFETY: the checked entry excludes nulls. Both executables link the
    // same library and have the exact same state layout.
    unsafe {
        storage_iteration(
            &mut *owner.cast::<StorageOs>(),
            &mut *leases.cast::<LeasePoller>(),
        );
    }
}

pub(super) fn dispatch(storage: &mut StorageOs, leases: &mut LeasePoller) -> ! {
    if !resident::ready() {
        storage_safe_wait_loop("unexpected service text");
    }
    loop {
        let next = storage.reader.next_image();
        let owner = core::ptr::from_mut(&mut *storage).cast();
        let poller = core::ptr::from_mut(&mut *leases).cast();
        // SAFETY: the service holds exclusive ownership of both reborrows
        // and returns to this dispatcher before accepting the next version.
        if !unsafe { resident::invoke(next, owner, poller) } {
            storage_safe_wait_loop("wrong service text");
        }
    }
}
