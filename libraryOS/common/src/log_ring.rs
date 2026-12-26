//! Log forwarding ring (DisplayOS -> DiagnosticsOS).
//!
//! - Single-producer (DisplayOS) / single-consumer (DiagnosticsOS).
//! - Record format: [len: u32 LE][payload bytes]

use core::sync::atomic::{AtomicU32, Ordering};

use crate::bootinfo::BootInfo;
use crate::cap::{Capability, Rights};
use crate::resid::ResId;
use crate::{Error, Result};

pub const LOG_RING_MAGIC: u32 = 0x4C4F_4752; // "LOGR"
pub const LOG_RING_VERSION: u16 = 1;

pub const LOG_RING_PAGE_COUNT: usize = 16;
pub const LOG_RING_PAGE_SIZE: usize = 4096;
pub const LOG_RING_TOTAL_LEN: usize = LOG_RING_PAGE_COUNT * LOG_RING_PAGE_SIZE;

// Keep within canonical-low and away from surfv2 backbuffer window.
#[cfg(not(target_arch = "wasm32"))]
pub const LOG_RING_BASE_UVA: usize = 0x0000_0003_2F80_0000;

pub const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> crate::xchan2::XChan2EndpointV1 {
    crate::xchan2::log_ring_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

#[repr(C)]
pub struct LogRingHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub size: u32, // bytes in buf
    pub prod: AtomicU32,
    pub cons: AtomicU32,
    pub dropped: AtomicU32,
    pub doorbell_ready: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogRingError {
    NotReady,
    Empty,
    Full,
    TooLarge,
    Invalid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogRingSignalOutcome {
    DoorbellNotPublished,
    Signaled,
    SignalFailed,
}

#[inline(always)]
fn header_ptr(base_uva: usize) -> *mut LogRingHeaderV1 {
    base_uva as *mut LogRingHeaderV1
}

#[inline(always)]
fn header_size() -> usize {
    core::mem::size_of::<LogRingHeaderV1>()
}

#[inline(always)]
fn buf_ptr(base_uva: usize) -> *mut u8 {
    (base_uva + header_size()) as *mut u8
}

#[inline(always)]
fn buf_size(total_len: usize) -> usize {
    total_len.saturating_sub(header_size())
}

#[inline(always)]
pub fn ring_ready(base_uva: usize) -> bool {
    let hdr = unsafe { &*header_ptr(base_uva) };
    hdr.magic == LOG_RING_MAGIC && hdr.version == LOG_RING_VERSION && hdr.size != 0
}

#[inline(always)]
pub fn drops_total(base_uva: usize) -> u32 {
    let hdr = unsafe { &*header_ptr(base_uva) };
    hdr.dropped.load(Ordering::Relaxed)
}

pub fn init_producer_header(base_uva: usize, total_len: usize) -> Result<()> {
    if total_len < header_size() {
        return Err(Error::InvalidArgument);
    }
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    hdr.magic = LOG_RING_MAGIC;
    hdr.version = LOG_RING_VERSION;
    hdr.flags = 0;
    hdr.size = buf_size(total_len) as u32;
    hdr.prod.store(0, Ordering::Release);
    hdr.cons.store(0, Ordering::Release);
    hdr.dropped.store(0, Ordering::Release);
    hdr.doorbell_ready.store(0, Ordering::Release);
    hdr.doorbell_packed = 0;
    hdr.doorbell_mac = 0;
    Ok(())
}

/// Publish a receiver-created doorbell capability into the ring header.
///
/// Writer side must store `doorbell_ready` with `Release` after writing payload.
pub fn publish_doorbell_cap(base_uva: usize, cap: &Capability) {
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let (packed, mac) = pack_cap(cap);
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, packed);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, mac);
    }
    hdr.doorbell_ready.store(1, Ordering::Release);
}

/// Load a published doorbell capability from the ring header.
///
/// Reader side must observe `doorbell_ready` with `Acquire` before payload read.
pub fn try_load_doorbell_cap(base_uva: usize) -> Option<Capability> {
    let hdr = unsafe { &*header_ptr(base_uva) };
    if hdr.doorbell_ready.load(Ordering::Acquire) == 0 {
        return None;
    }
    let packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
    let mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
    unpack_cap(packed, mac)
}

fn pack_cap(cap: &Capability) -> (u64, u64) {
    let packed = ((cap.rights as u64) << 32) | (cap.res_id as u64);
    (packed, cap.mac)
}

fn unpack_cap(packed: u64, mac: u64) -> Option<Capability> {
    let res_id = (packed & 0xFFFF_FFFF) as u32;
    let rights = (packed >> 32) as u32;
    if res_id == 0 || rights == 0 || mac == 0 {
        return None;
    }
    Some(Capability {
        res_id,
        rights,
        mac,
    })
}

#[inline(always)]
fn ring_used(prod: usize, cons: usize, cap: usize) -> usize {
    if prod >= cons {
        prod - cons
    } else {
        cap - (cons - prod)
    }
}

fn write_bytes_ring(buf: *mut u8, cap: usize, off: usize, src: &[u8]) {
    for (i, b) in src.iter().enumerate() {
        let idx = (off + i) % cap;
        unsafe {
            *buf.add(idx) = *b;
        }
    }
}

fn read_bytes_ring(buf: *mut u8, cap: usize, off: usize, dst: &mut [u8]) {
    for (i, b) in dst.iter_mut().enumerate() {
        let idx = (off + i) % cap;
        unsafe {
            *b = *buf.add(idx);
        }
    }
}

pub fn push_record(base_uva: usize, payload: &[u8]) -> core::result::Result<(), LogRingError> {
    if !ring_ready(base_uva) {
        return Err(LogRingError::NotReady);
    }
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let cap = hdr.size as usize;
    if cap == 0 {
        return Err(LogRingError::NotReady);
    }
    let need = payload.len().saturating_add(4);
    if need == 0 || need >= cap {
        hdr.dropped.fetch_add(1, Ordering::Relaxed);
        return Err(LogRingError::TooLarge);
    }
    let prod = hdr.prod.load(Ordering::Acquire) as usize;
    let cons = hdr.cons.load(Ordering::Acquire) as usize;
    let used = ring_used(prod, cons, cap);
    let free = cap.saturating_sub(used);
    if free <= need {
        hdr.dropped.fetch_add(1, Ordering::Relaxed);
        return Err(LogRingError::Full);
    }

    let buf = buf_ptr(base_uva);
    let len_bytes = (payload.len() as u32).to_le_bytes();
    write_bytes_ring(buf, cap, prod, &len_bytes);
    write_bytes_ring(buf, cap, (prod + 4) % cap, payload);

    let new_prod = (prod + need) % cap;
    hdr.prod.store(new_prod as u32, Ordering::Release);
    Ok(())
}

/// Push a record and then attempt to signal the published doorbell.
///
/// Existing `push_record` call sites can remain unchanged.
pub fn push_record_and_signal(
    base_uva: usize,
    payload: &[u8],
) -> core::result::Result<LogRingSignalOutcome, LogRingError> {
    push_record_and_signal_with(base_uva, payload, |cap| {
        crate::eventtx::event_signal(cap).is_ok()
    })
}

fn push_record_and_signal_with<F>(
    base_uva: usize,
    payload: &[u8],
    signal_fn: F,
) -> core::result::Result<LogRingSignalOutcome, LogRingError>
where
    F: FnOnce(&Capability) -> bool,
{
    push_record(base_uva, payload)?;
    Ok(match try_load_doorbell_cap(base_uva) {
        Some(cap) if signal_fn(&cap) => LogRingSignalOutcome::Signaled,
        Some(_) => LogRingSignalOutcome::SignalFailed,
        None => LogRingSignalOutcome::DoorbellNotPublished,
    })
}

pub fn pop_record(base_uva: usize, out: &mut [u8]) -> core::result::Result<usize, LogRingError> {
    if !ring_ready(base_uva) {
        return Err(LogRingError::NotReady);
    }
    let hdr = unsafe { &mut *header_ptr(base_uva) };
    let cap = hdr.size as usize;
    if cap == 0 {
        return Err(LogRingError::NotReady);
    }
    let prod = hdr.prod.load(Ordering::Acquire) as usize;
    let cons = hdr.cons.load(Ordering::Acquire) as usize;
    if prod == cons {
        return Err(LogRingError::Empty);
    }
    let avail = ring_used(prod, cons, cap);
    if avail < 4 {
        return Err(LogRingError::Invalid);
    }

    let buf = buf_ptr(base_uva);
    let mut len_bytes = [0u8; 4];
    read_bytes_ring(buf, cap, cons, &mut len_bytes);
    let len = u32::from_le_bytes(len_bytes) as usize;
    if len == 0 || len > cap.saturating_sub(8) {
        let new_cons = (cons + 1) % cap;
        hdr.cons.store(new_cons as u32, Ordering::Release);
        return Err(LogRingError::Invalid);
    }
    if avail < 4 + len {
        return Err(LogRingError::NotReady);
    }
    if len > out.len() {
        let new_cons = (cons + 4 + len) % cap;
        hdr.cons.store(new_cons as u32, Ordering::Release);
        return Err(LogRingError::TooLarge);
    }

    read_bytes_ring(buf, cap, (cons + 4) % cap, &mut out[..len]);
    let new_cons = (cons + 4 + len) % cap;
    hdr.cons.store(new_cons as u32, Ordering::Release);
    Ok(len)
}

/// # Safety
///
/// `boot_info` must be non-null and point to a mapped, valid `BootInfo` for
/// the duration of this call.
pub unsafe fn select_ring_caps_from_bootinfo(
    boot_info: *const BootInfo,
) -> Result<[Capability; LOG_RING_PAGE_COUNT]> {
    unsafe {
        let boot = BootInfo::from_ptr(boot_info.cast::<u8>()).ok_or(Error::InvalidArgument)?;
        let Some(slice) = boot.log_ring_caps() else {
            return Err(Error::NotFound);
        };
        if slice.len() < LOG_RING_PAGE_COUNT {
            return Err(Error::NotFound);
        }

        let mut out = [Capability::default(); LOG_RING_PAGE_COUNT];
        let mut base_pfn = 0u32;
        for (idx, cap) in slice.iter().copied().take(LOG_RING_PAGE_COUNT).enumerate() {
            let res = ResId::new(cap.res_id);
            if res.ty() != 0x0 {
                return Err(Error::InvalidArgument);
            }
            let rights = Rights::from_bits_truncate(cap.rights);
            if !rights.contains(Rights::R | Rights::W | Rights::D) || rights.contains(Rights::M) {
                return Err(Error::InvalidArgument);
            }
            let pfn = res.payload();
            if idx == 0 {
                base_pfn = pfn;
            } else if pfn != base_pfn.saturating_add(idx as u32) {
                return Err(Error::NotFound);
            }
            out[idx] = cap;
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec;

    fn make_test_ring(total_len: usize) -> (usize, Vec<u64>) {
        let words = total_len.div_ceil(core::mem::size_of::<u64>());
        let mut backing = vec![0u64; words.max(1)];
        let base_uva = backing.as_mut_ptr() as usize;
        init_producer_header(base_uva, total_len).expect("log ring init should succeed");
        (base_uva, backing)
    }

    fn test_capability() -> Capability {
        Capability {
            res_id: 0x0000_0042,
            rights: (Rights::R | Rights::W).bits(),
            mac: 0xAABB_CCDD_EEFF_0011,
        }
    }

    #[test]
    fn doorbell_publish_load_roundtrip() {
        let (base_uva, _backing) = make_test_ring(LOG_RING_PAGE_SIZE);
        let cap = test_capability();
        publish_doorbell_cap(base_uva, &cap);
        assert_eq!(try_load_doorbell_cap(base_uva), Some(cap));
    }

    #[test]
    fn doorbell_load_obeys_ready_ordering() {
        let (base_uva, _backing) = make_test_ring(LOG_RING_PAGE_SIZE);
        let cap = test_capability();
        let hdr = unsafe { &mut *header_ptr(base_uva) };
        let (packed, mac) = pack_cap(&cap);
        unsafe {
            core::ptr::write_volatile(&mut hdr.doorbell_packed, packed);
            core::ptr::write_volatile(&mut hdr.doorbell_mac, mac);
        }
        hdr.doorbell_ready.store(0, Ordering::Release);
        assert_eq!(try_load_doorbell_cap(base_uva), None);

        hdr.doorbell_ready.store(1, Ordering::Release);
        assert_eq!(try_load_doorbell_cap(base_uva), Some(cap));
    }

    #[test]
    fn push_record_signal_outcome_is_reported() {
        let (base_uva, _backing) = make_test_ring(LOG_RING_PAGE_SIZE);

        let outcome = push_record_and_signal_with(base_uva, b"first", |_cap| true)
            .expect("push should succeed without doorbell");
        assert_eq!(outcome, LogRingSignalOutcome::DoorbellNotPublished);

        let cap = test_capability();
        publish_doorbell_cap(base_uva, &cap);

        let outcome = push_record_and_signal_with(base_uva, b"second", |_cap| true)
            .expect("push should succeed and signal should be attempted");
        assert_eq!(outcome, LogRingSignalOutcome::Signaled);

        let outcome = push_record_and_signal_with(base_uva, b"third", |_cap| false)
            .expect("push should succeed even when signal fails");
        assert_eq!(outcome, LogRingSignalOutcome::SignalFailed);
    }
}
