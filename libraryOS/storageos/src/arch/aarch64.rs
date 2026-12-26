#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use alloc::vec::Vec;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering;
#[cfg(not(target_os = "none"))]
use core::sync::atomic::fence;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use libos_common::cap::Capability;
use libos_common::cap::Perm;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use libos_common::{Error, Result};
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use spin::Mutex;

pub const PCI_MMIO_BASE: usize = 0x0000_0003_2200_0000;
pub const VRING_UVA_BASE: usize = 0x0000_0003_2000_0000;
/// storage.request_channel.v1 pages (BOOTREC_STORAGE_CAPS), mapped R|W.
pub const REQUEST_CHANNEL_UVA_BASE: Option<usize> = Some(0x0000_0003_2400_0000);

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static VRING_CACHE_CAPS: Mutex<Vec<Capability>> = Mutex::new(Vec::new());
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
static VRING_CACHE_CAPS_MISMATCH_LOGGED: AtomicBool = AtomicBool::new(false);

pub fn vring_map_perm() -> Perm {
    Perm::R | Perm::W | Perm::UC
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn cap_fields(cap: &Capability) -> (u32, u32, u64) {
    unsafe {
        (
            core::ptr::read_unaligned(core::ptr::addr_of!(cap.res_id)),
            core::ptr::read_unaligned(core::ptr::addr_of!(cap.rights)),
            core::ptr::read_unaligned(core::ptr::addr_of!(cap.mac)),
        )
    }
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn cap_sequence_matches(lhs: &[Capability], rhs: &[Capability]) -> bool {
    lhs.len() == rhs.len()
        && lhs
            .iter()
            .zip(rhs.iter())
            .all(|(left, right)| cap_fields(left) == cap_fields(right))
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn register_vring_cache_caps(caps: &[Capability]) -> Result<()> {
    let mut guard = VRING_CACHE_CAPS.lock();
    if guard.is_empty() {
        guard.extend_from_slice(caps);
        return Ok(());
    }
    if cap_sequence_matches(&guard, caps) {
        return Ok(());
    }
    if !VRING_CACHE_CAPS_MISMATCH_LOGGED.swap(true, Ordering::AcqRel) {
        let (stored_res, stored_rights, stored_mac) =
            guard.first().map(cap_fields).unwrap_or((0, 0, 0));
        let (new_res, new_rights, new_mac) = caps.first().map(cap_fields).unwrap_or((0, 0, 0));
        let mut msg: heapless::String<192> = heapless::String::new();
        let _ = core::fmt::write(
            &mut msg,
            format_args!(
                "[STORAGEOS][WARN] vring cache caps mismatch stored_len={} new_len={} stored0=0x{:08x}/0x{:08x}/0x{:016x} new0=0x{:08x}/0x{:08x}/0x{:016x}",
                guard.len(),
                caps.len(),
                stored_res,
                stored_rights,
                stored_mac,
                new_res,
                new_rights,
                new_mac
            ),
        );
        crate::log_str(msg.as_str());
    }
    Err(Error::IOError)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn clear_vring_cache_caps() {
    VRING_CACHE_CAPS.lock().clear();
    VRING_CACHE_CAPS_MISMATCH_LOGGED.store(false, Ordering::Release);
}

#[cfg(not(target_os = "none"))]
fn cache_maint_vring_range(_ptr: *const u8, _len: usize, _op: u32) {}

#[cfg(not(target_os = "none"))]
pub fn flush_cache_range(ptr: *const u8, len: usize) {
    cache_maint_vring_range(ptr, len, abi::cache::CACHE_MAINT_FLUSH_INVALIDATE);
    fence(Ordering::SeqCst);
}
