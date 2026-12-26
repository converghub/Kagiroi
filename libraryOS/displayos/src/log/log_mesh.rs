use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::util::sync::Mutex;

use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Perm};
use libos_common::log_ring;

use crate::syscall;

static LOG_RING_READY: AtomicBool = AtomicBool::new(false);
static LOG_RING_CLAIMED: AtomicBool = AtomicBool::new(false);
static LOG_RING_CAPS: Mutex<Option<[Capability; log_ring::LOG_RING_PAGE_COUNT]>> = Mutex::new(None);

static LOG_MESH_PUSHED: AtomicU64 = AtomicU64::new(0);
static LOG_MESH_DROPPED: AtomicU64 = AtomicU64::new(0);
static LOG_MESH_OVERSIZE: AtomicU64 = AtomicU64::new(0);
static LOG_MESH_TRACE_SEQ: AtomicU64 = AtomicU64::new(0);

const LOG_MESH_MAX_RECORD: usize = 1024;

#[derive(Clone, Copy, Debug, Default)]
pub struct LogMeshStats {
    pub pushed: u64,
    pub dropped: u64,
    pub oversize: u64,
    pub ring_drops: u32,
}

pub(crate) fn init_for_display(boot_info_ptr: *const BootInfo) -> libos_common::Result<()> {
    if LOG_RING_READY.load(Ordering::Acquire) {
        return Ok(());
    }
    if boot_info_ptr.is_null() {
        return Err(libos_common::Error::InvalidArgument);
    }
    let caps = unsafe { log_ring::select_ring_caps_from_bootinfo(boot_info_ptr) }?;
    // BootInfo tokens are already delegated; page-map validates exact resident authority.
    for (idx, cap) in caps.iter().enumerate() {
        let vaddr = log_ring::LOG_RING_BASE_UVA + idx * log_ring::LOG_RING_PAGE_SIZE;
        syscall::exo_page_map(None, cap, vaddr, Perm::R | Perm::W)?;
    }
    log_ring::init_producer_header(log_ring::LOG_RING_BASE_UVA, log_ring::LOG_RING_TOTAL_LEN)?;
    {
        let hdr = unsafe { &*(log_ring::LOG_RING_BASE_UVA as *const log_ring::LogRingHeaderV1) };
        if hdr.magic != log_ring::LOG_RING_MAGIC
            || hdr.version != log_ring::LOG_RING_VERSION
            || hdr.size == 0
        {
            let meta = abi::bootchk::BootchkRingMeta {
                base_uva: log_ring::LOG_RING_BASE_UVA as u64,
                base_kva: 0,
                magic: hdr.magic as u64,
                version: hdr.version as u32,
                entry_count: hdr.size,
                stride: 1,
                head: hdr.cons.load(Ordering::Acquire),
                tail: hdr.prod.load(Ordering::Acquire),
                seq: 0,
                latch: 0,
                canary_hdr: 0,
                canary_tail: 0,
                owner_pid: crate::DISPLAYOS_PID,
                expected_magic: log_ring::LOG_RING_MAGIC as u64,
                expected_version: log_ring::LOG_RING_VERSION as u32,
                expected_count: hdr.size,
                expected_stride: 1,
                head_status: 0,
                tail_status: 0,
            };
            crate::serial_println!(
                "{}",
                abi::bootchk::BootchkRingError {
                    id: "log_mesh",
                    reason: "header",
                    meta
                }
            );
            let _ = crate::syscall::exo_abort();
            loop {
                core::hint::spin_loop();
            }
        }
    }
    *LOG_RING_CAPS.lock() = Some(caps);
    LOG_RING_READY.store(true, Ordering::Release);
    LOG_RING_CLAIMED.store(true, Ordering::Release);
    Ok(())
}

pub(crate) fn grant_to(pid: u32) -> libos_common::Result<()> {
    if !LOG_RING_READY.load(Ordering::Acquire) {
        return Err(libos_common::Error::NotFound);
    }
    if !LOG_RING_CLAIMED.load(Ordering::Acquire) {
        return Err(libos_common::Error::NotFound);
    }
    let caps = LOG_RING_CAPS.lock();
    let Some(caps) = caps.as_ref() else {
        return Err(libos_common::Error::NotFound);
    };
    for cap in caps.iter() {
        kagiroi_compat_rt::exo_grant(pid, cap)?;
    }
    Ok(())
}

pub(crate) fn push_record(bytes: &[u8]) {
    if !LOG_RING_READY.load(Ordering::Acquire) {
        return;
    }
    if bytes.len() > LOG_MESH_MAX_RECORD {
        LOG_MESH_OVERSIZE.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut decorated = [0u8; LOG_MESH_MAX_RECORD];
    let payload = if has_trace_id(bytes) {
        bytes
    } else {
        let trace_id = next_log_mesh_trace_id(bytes);
        append_trace_id(bytes, trace_id, &mut decorated).unwrap_or(bytes)
    };
    match log_ring::push_record(log_ring::LOG_RING_BASE_UVA, payload) {
        Ok(()) => {
            LOG_MESH_PUSHED.fetch_add(1, Ordering::Relaxed);
        }
        Err(_) => {
            LOG_MESH_DROPPED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

pub(crate) fn stats_snapshot() -> LogMeshStats {
    LogMeshStats {
        pushed: LOG_MESH_PUSHED.load(Ordering::Acquire),
        dropped: LOG_MESH_DROPPED.load(Ordering::Acquire),
        oversize: LOG_MESH_OVERSIZE.load(Ordering::Acquire),
        ring_drops: log_ring::drops_total(log_ring::LOG_RING_BASE_UVA),
    }
}

pub(crate) fn is_ready() -> bool {
    LOG_RING_READY.load(Ordering::Acquire)
}

fn has_trace_id(bytes: &[u8]) -> bool {
    bytes.windows(b"trace_id=".len()).any(|w| w == b"trace_id=")
}

fn next_log_mesh_trace_id(bytes: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01B3;

    let seq = LOG_MESH_TRACE_SEQ
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1);
    let mut hash = FNV_OFFSET ^ seq.rotate_left(13);
    for &b in bytes.iter().take(96) {
        hash ^= b as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    let mixed = hash ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let folded = mixed ^ (mixed >> 33) ^ (mixed << 11);
    if folded == 0 { 1 } else { folded }
}

fn append_trace_id<'a>(
    bytes: &[u8],
    trace_id: u64,
    out: &'a mut [u8; LOG_MESH_MAX_RECORD],
) -> Option<&'a [u8]> {
    const PREFIX: &[u8] = b" trace_id=0x";
    const HEX: &[u8; 16] = b"0123456789abcdef";

    let mut src_len = bytes.len();
    let trailing_newline = src_len > 0 && bytes[src_len - 1] == b'\n';
    if trailing_newline {
        src_len -= 1;
    }

    let needed = src_len
        .saturating_add(PREFIX.len())
        .saturating_add(16)
        .saturating_add(if trailing_newline { 1 } else { 0 });
    if needed > LOG_MESH_MAX_RECORD {
        return None;
    }

    out[..src_len].copy_from_slice(&bytes[..src_len]);
    let mut cursor = src_len;
    out[cursor..cursor + PREFIX.len()].copy_from_slice(PREFIX);
    cursor += PREFIX.len();
    for shift in (0..16).rev() {
        let nibble = ((trace_id >> (shift * 4)) & 0xF) as usize;
        out[cursor] = HEX[nibble];
        cursor += 1;
    }
    if trailing_newline {
        out[cursor] = b'\n';
        cursor += 1;
    }
    Some(&out[..cursor])
}
