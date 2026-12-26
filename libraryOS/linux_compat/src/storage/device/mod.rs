extern crate alloc;

use alloc::{boxed::Box, format, vec::Vec};
use core::cmp::min;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::cap::{Capability, Perm};
use libos_common::dma::{DmaCapabilityRoleV1, DmaManager, lease_boot_dma_role};
use libos_common::fs::BlockDevice;
use libos_common::mem::{MmapFlags, MmapProt};
use libos_common::resid::ResId;
use libos_common::task::WaitSet;
use libos_common::{Error, Result};
use spin::Mutex;

use abi::namespace::NamespaceId;
use abi::storage::{
    STORAGE_COMPLETION_STATUS_INVALID, STORAGE_COMPLETION_STATUS_IO,
    STORAGE_COMPLETION_STATUS_NOT_FOUND, STORAGE_COMPLETION_STATUS_OK,
    STORAGE_COMPLETION_STATUS_PERM, STORAGE_QUEUE_MAX_IOV, StorageCompletion, StorageIov,
    StorageOpcode,
};

use crate::{
    map_caps_slice, storage_client,
    storage_client::{STORAGE_COMPLETION_SIMPLE_MODE, StorageSubmit, StorageWaitGuard},
    storage_log, sys_mmap, sys_munmap,
};

const PAGE_SIZE: usize = 4096;
const SECTOR_SIZE: usize = 512;
const MAX_DMA_BYTES: usize = STORAGE_QUEUE_MAX_IOV * PAGE_SIZE;
const DEFAULT_DEVICE_MASK: u32 = 0x1;
static READ_IO_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const READ_IO_TRACE_LIMIT: usize = 32;
static SUBMIT_STAGE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const SUBMIT_STAGE_LOG_LIMIT: usize = 64;
static WAIT_SEQ_STAGE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_SEQ_STAGE_LOG_LIMIT: usize = 64;

fn emit_storage_log(event: &str, build: impl FnOnce(&mut storage_log::StorageLogBuilder)) {
    storage_client::emit_storage_log(event, build);
}

#[allow(unreachable_patterns)]
fn opcode_label(opcode: StorageOpcode) -> &'static str {
    match opcode {
        StorageOpcode::Identify => "identify",
        StorageOpcode::Write => "write",
        StorageOpcode::Read => "read",
        StorageOpcode::Flush => "flush",
        _ => "unknown",
    }
}

#[derive(Clone, Copy)]
struct DmaPage {
    uva: usize,
    phys: u64,
    dma_cap: Capability,
}

struct DmaPool {
    pages: Vec<DmaPage>,
    _dma_manager: DmaManager,
}

static WAIT_SEQ_DIRECT_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_SEQ_DIRECT_LIMIT: usize = 32;
static SUBMIT_IO_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const SUBMIT_IO_TRACE_LIMIT: usize = 16;
static SUBMIT_IO_DIRECT_MODE: AtomicBool = AtomicBool::new(false);
static SUBMIT_IO_DIRECT_COUNT: AtomicU64 = AtomicU64::new(0);
const SUBMIT_IO_DIRECT_LIMIT: u64 = 128;

fn submit_io_force_direct_trace() -> bool {
    if SUBMIT_IO_DIRECT_MODE.load(AtomicOrdering::Relaxed) {
        return true;
    }
    if SUBMIT_IO_TRACE_COUNT.load(AtomicOrdering::Relaxed) >= SUBMIT_IO_TRACE_LIMIT
        && SUBMIT_IO_DIRECT_MODE
            .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
            .is_ok()
    {
        storage_client::log_fs_direct_line(b"[FSDBG] submit_io direct trace enabled");
    }
    SUBMIT_IO_DIRECT_MODE.load(AtomicOrdering::Relaxed)
}

fn submit_io_direct_log(label: &str, seq: u64, token: u64, opcode: StorageOpcode) {
    if !submit_io_force_direct_trace() {
        return;
    }
    let count = SUBMIT_IO_DIRECT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if count >= SUBMIT_IO_DIRECT_LIMIT {
        if count == SUBMIT_IO_DIRECT_LIMIT {
            storage_client::log_fs_direct_line(b"[FSDBG] submit_io direct trace capped");
        }
        return;
    }
    storage_client::emit_storage_log("submit_io_direct", |log| {
        log.note("label", label);
        log.seq(seq);
        log.token(token);
        log.opcode(opcode_label(opcode));
        log.dec("sample", count + 1);
    });
    let msg = format!(
        "[FSDBG] submit_io {} seq=0x{:x} token=0x{:x} opcode=0x{:x} sample={}",
        label,
        seq,
        token,
        opcode as u32,
        count + 1
    );
    storage_client::log_fs_direct_line(msg.as_bytes());
}

fn trace_submit_io(msg: &[u8]) {
    let prev = SUBMIT_IO_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if prev < SUBMIT_IO_TRACE_LIMIT {
        storage_client::log_fs_line(msg);
    } else if prev == SUBMIT_IO_TRACE_LIMIT {
        storage_client::log_fs_line(b"storage submit_io trace capped");
    }
}

fn should_sample(sample: usize, limit: usize) -> bool {
    sample < limit || sample.is_power_of_two()
}

fn log_submit_stage(label: &str, seq: u64, token: u64, opcode: StorageOpcode) {
    let sample = SUBMIT_STAGE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if !should_sample(sample, SUBMIT_STAGE_LOG_LIMIT) {
        return;
    }
    storage_client::emit_storage_log("submit_io_stage", |log| {
        log.note("label", label);
        log.seq(seq);
        log.token(token);
        log.opcode(opcode_label(opcode));
        log.dec("sample", sample as u64 + 1);
    });
    let msg = format!(
        "[FSDBG] submit_io stage={} seq=0x{:016x} token=0x{:016x} opcode=0x{:x} sample={}",
        label,
        seq,
        token,
        opcode as u32,
        sample + 1
    );
    storage_client::log_fs_line(msg.as_bytes());
}

fn log_wait_seq_stage(label: &str, seq: u64, status: Option<u16>) {
    let sample = WAIT_SEQ_STAGE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if !should_sample(sample, WAIT_SEQ_STAGE_LOG_LIMIT) {
        return;
    }
    storage_client::emit_storage_log("wait_for_seq_stage", |log| {
        log.note("label", label);
        log.seq(seq);
        if let Some(st) = status {
            log.status(st as u32);
        }
        log.dec("sample", sample as u64 + 1);
    });
    match status {
        Some(status) => {
            let msg = format!(
                "[FSDBG] wait_for_seq stage={} seq=0x{:016x} status=0x{:04x} sample={}",
                label,
                seq,
                status as u32,
                sample + 1
            );
            storage_client::log_fs_line(msg.as_bytes());
        }
        None => {
            let msg = format!(
                "[FSDBG] wait_for_seq stage={} seq=0x{:016x} sample={}",
                label,
                seq,
                sample + 1
            );
            storage_client::log_fs_line(msg.as_bytes());
        }
    }
}

fn log_wait_seq_queue_snapshot(
    event: &str,
    seq: u64,
    snapshot: &storage_client::QueueStateSnapshot,
) {
    storage_client::emit_storage_log(event, |log| {
        log.seq(seq);
        log.dec("head", snapshot.head as u64);
        log.dec("tail", snapshot.tail as u64);
        log.hex("queue_seq", snapshot.seq);
        log.dec("pending_sample", snapshot.pending_count as u64);
        log.dec("slots_sampled", snapshot.slots.len() as u64);
        for (idx, sample) in snapshot.slots.iter().take(4).enumerate() {
            let slot_idx_key = format!("slot{}_idx", idx);
            let slot_status_key = format!("slot{}_status", idx);
            let slot_seq_key = format!("slot{}_seq", idx);
            let slot_token_key = format!("slot{}_token", idx);
            log.dec(&slot_idx_key, sample.index as u64);
            log.hex(&slot_status_key, sample.status as u64);
            log.hex(&slot_seq_key, sample.seq);
            log.hex(&slot_token_key, sample.user_token);
        }
    });
}

fn wait_seq_queue_head_tail_hint() -> (u32, u32) {
    storage_client::queue_state_snapshot(1)
        .map(|snapshot| (snapshot.head, snapshot.tail))
        .unwrap_or((0, 0))
}

#[inline(always)]
fn wait_for_seq_notfound_recovery_rounds() -> usize {
    fn parse(raw: Option<&'static str>) -> Option<usize> {
        let v = raw?.trim();
        if v.is_empty() {
            return None;
        }
        v.parse::<usize>().ok()
    }
    #[cfg(target_arch = "aarch64")]
    let default_rounds = 16usize;
    #[cfg(not(target_arch = "aarch64"))]
    let default_rounds = 8usize;
    parse(option_env!("KAGIROI_STORAGE_WAIT_NOTFOUND_RECOVERY_ROUNDS"))
        .or_else(|| parse(option_env!("KAGIROI_STORAGE_WAIT_TIMEOUT_RESCUE_ROUNDS")))
        .unwrap_or(default_rounds)
        .clamp(4, 64)
}

fn try_recover_wait_for_seq_notfound(seq: u64) -> Result<Option<StorageCompletion>> {
    let recovery_rounds = wait_for_seq_notfound_recovery_rounds();

    let stats_before = storage_client::wait_guard_stats_snapshot();
    let (hdr_head_pre, hdr_tail_pre) = wait_seq_queue_head_tail_hint();
    let pre_msg = format!(
        "[FSDBG] wait_for_seq_notfound pre seq=0x{:016x} cache_len={} hdr_head={} hdr_tail={} raw_head={} raw_tail={}",
        seq, stats_before.cache_len, hdr_head_pre, hdr_tail_pre, hdr_head_pre, hdr_tail_pre
    );
    storage_client::log_fs_direct_line(pre_msg.as_bytes());

    let label = format!("wait_for_seq_notfound_seq_0x{:016x}", seq);
    let (mut drained_n, mut cache_len_after_drain) =
        storage_client::force_drain_completions(label.as_str());
    let mut recovered = storage_client::poll_completion_for_seq(seq)?;

    // 1 回の drain で target seq に届かない場合があるため、NotFound 時のみ限定リトライする。
    if recovered.is_none() {
        for round in 0..recovery_rounds {
            crate::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
            storage_client::resume_dispatch();
            let retry_label = format!("wait_for_seq_notfound_seq_0x{:016x}_r{}", seq, round + 1);
            let (extra_drained, extra_cache_len) =
                storage_client::force_drain_completions(retry_label.as_str());
            drained_n = drained_n.saturating_add(extra_drained);
            cache_len_after_drain = extra_cache_len;
            recovered = storage_client::poll_completion_for_seq(seq)?;
            if recovered.is_some() || extra_drained == 0 {
                break;
            }
        }
    }

    if recovered.is_none() {
        storage_client::wait_guard_force_recover("wait_for_seq_notfound");
        for round in 0..2usize {
            crate::wait::wait_nohang(WaitSet::IPC_STOR | WaitSet::TIMER0);
            storage_client::resume_dispatch();
            let retry_label = format!(
                "wait_for_seq_notfound_seq_0x{:016x}_force_r{}",
                seq,
                round + 1
            );
            let (extra_drained, extra_cache_len) =
                storage_client::force_drain_completions(retry_label.as_str());
            drained_n = drained_n.saturating_add(extra_drained);
            cache_len_after_drain = extra_cache_len;
            recovered = storage_client::poll_completion_for_seq(seq)?;
            if recovered.is_some() || extra_drained == 0 {
                break;
            }
        }
    }
    let found = recovered.is_some();
    let stats_after = storage_client::wait_guard_stats_snapshot();
    let queue_post = storage_client::queue_state_snapshot(4);
    let (hdr_head_post, hdr_tail_post, drained_max_seq) = if let Some(snapshot) = queue_post {
        let max_seq = snapshot
            .slots
            .iter()
            .map(|sample| sample.seq)
            .max()
            .unwrap_or(0);
        (snapshot.head, snapshot.tail, max_seq)
    } else {
        (0, 0, 0)
    };
    let post_msg = format!(
        "[FSDBG] wait_for_seq_notfound post seq=0x{:016x} drained_n={} drained_max_seq=0x{:016x} found={} cache_len_before={} cache_len_after_drain={} cache_len_post={} hdr_head={} hdr_tail={} raw_head={} raw_tail={}",
        seq,
        drained_n,
        drained_max_seq,
        found as u8,
        stats_before.cache_len,
        cache_len_after_drain,
        stats_after.cache_len,
        hdr_head_post,
        hdr_tail_post,
        hdr_head_post,
        hdr_tail_post
    );
    storage_client::log_fs_direct_line(post_msg.as_bytes());
    storage_client::emit_storage_log("wait_for_seq_notfound_drain", |log| {
        log.seq(seq);
        log.dec("cache_before", stats_before.cache_len as u64);
        log.dec("cache_after_drain", cache_len_after_drain as u64);
        log.dec("cache_post", stats_after.cache_len as u64);
        log.dec("drained_n", drained_n as u64);
        log.dec("recovery_rounds", recovery_rounds as u64);
        log.hex("drained_max_seq", drained_max_seq);
        log.bool_flag("found", found);
        log.dec("hdr_head_pre", hdr_head_pre as u64);
        log.dec("hdr_tail_pre", hdr_tail_pre as u64);
        log.dec("hdr_head_post", hdr_head_post as u64);
        log.dec("hdr_tail_post", hdr_tail_post as u64);
    });
    Ok(recovered)
}

fn log_fs_line_checked(message: &[u8], context: &'static str) {
    let before = storage_client::log_failure_count();
    storage_client::log_fs_line(message);
    let after = storage_client::log_failure_count();
    if after > before {
        let direct = format!(
            "[FSDBG] log_fs_line failure context={} before={} after={}",
            context, before, after
        );
        storage_client::log_fs_direct_line(direct.as_bytes());
    }
}

impl DmaPool {
    fn new(page_count: usize) -> Result<Self> {
        if page_count == 0 {
            return Err(Error::InvalidArgument);
        }
        let Some(boot) = (unsafe { BootInfo::from_ptr(bootinfo_base() as *const u8) }) else {
            return Err(Error::NotFound);
        };
        let dma_lease = unsafe { lease_boot_dma_role(boot, DmaCapabilityRoleV1::LinuxStorageData) }
            .map_err(|_| Error::PermissionDenied)?;
        let page_caps = dma_lease.page_caps().map_err(|_| Error::PermissionDenied)?;
        if page_caps.len() != page_count {
            return Err(Error::InvalidArgument);
        }
        let len = page_count
            .checked_mul(PAGE_SIZE)
            .ok_or(Error::InvalidArgument)?;
        let mut pages = Vec::new();
        pages
            .try_reserve_exact(page_count)
            .map_err(|_| Error::IOError)?;
        let prot = (MmapProt::READ | MmapProt::WRITE).to_raw();
        let flags = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
        let uva = sys_mmap(0, len, prot, flags, -1, 0)?;
        for (index, page_cap) in page_caps.iter().copied().enumerate() {
            let Some(page_offset) = index.checked_mul(PAGE_SIZE) else {
                let _ = sys_munmap(uva, len);
                return Err(Error::InvalidArgument);
            };
            let Some(page_uva) = uva.checked_add(page_offset) else {
                let _ = sys_munmap(uva, len);
                return Err(Error::InvalidArgument);
            };
            let phys = u64::from(ResId(page_cap.res_id).payload()) << 12;
            pages.push(DmaPage {
                uva: page_uva,
                phys,
                dma_cap: Capability::default(),
            });
        }
        sys_munmap(uva, len)?;
        if let Err(err) = map_caps_slice(page_caps, uva, Perm::R | Perm::W) {
            let _ = sys_munmap(uva, len);
            return Err(err);
        }
        unsafe {
            core::ptr::write_bytes(uva as *mut u8, 0, len);
        }

        let mut dma_manager = DmaManager::new();
        let dma_region = dma_manager.register_region(dma_lease)?;
        let dma_cap = *dma_region.capability();
        for page in pages.iter_mut() {
            page.dma_cap = dma_cap;
        }
        Ok(Self {
            pages,
            _dma_manager: dma_manager,
        })
    }

    fn prepare_iovs(&self, total_len: usize) -> Option<(Vec<StorageIov>, Vec<Capability>)> {
        let capacity = self.pages.len().checked_mul(PAGE_SIZE)?;
        if total_len > capacity {
            return None;
        }
        let mut remaining = total_len;
        let reserve = self.pages.len().min(STORAGE_QUEUE_MAX_IOV);
        let mut iovs = Vec::new();
        iovs.try_reserve_exact(reserve).ok()?;
        let mut caps = Vec::new();
        caps.try_reserve_exact(reserve).ok()?;
        for page in self.pages.iter() {
            if remaining == 0 {
                break;
            }
            let chunk = remaining.min(PAGE_SIZE);
            iovs.push(StorageIov {
                phys_addr: page.phys,
                len: chunk as u32,
                flags: 0,
            });
            caps.push(page.dma_cap);
            remaining -= chunk;
        }
        if remaining == 0 {
            Some((iovs, caps))
        } else {
            None
        }
    }

    fn fill(&self, iovs: &[StorageIov], value: u8) {
        for (idx, iov) in iovs.iter().enumerate() {
            let ptr = self.pages[idx].uva as *mut u8;
            unsafe {
                core::ptr::write_bytes(ptr, value, iov.len as usize);
            }
        }
    }

    fn copy_from_dma(&self, iovs: &[StorageIov], offset: usize, dst: &mut [u8]) {
        let mut remaining = dst.len();
        let mut skip = offset;
        let mut dst_ptr = dst.as_mut_ptr();
        for (idx, iov) in iovs.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let page_len = iov.len as usize;
            if skip >= page_len {
                skip -= page_len;
                continue;
            }
            let start = skip;
            let available = page_len - start;
            let copy_len = remaining.min(available);
            let src = (self.pages[idx].uva + start) as *const u8;
            unsafe {
                core::ptr::copy_nonoverlapping(src, dst_ptr, copy_len);
            }
            dst_ptr = unsafe { dst_ptr.add(copy_len) };
            remaining -= copy_len;
            skip = 0;
        }
    }

    fn copy_to_dma(&self, iovs: &[StorageIov], offset: usize, src: &[u8]) {
        let mut remaining = src.len();
        let mut skip = offset;
        let mut src_ptr = src.as_ptr();
        for (idx, iov) in iovs.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let page_len = iov.len as usize;
            if skip >= page_len {
                skip -= page_len;
                continue;
            }
            let start = skip;
            let available = page_len - start;
            let copy_len = remaining.min(available);
            let dst = (self.pages[idx].uva + start) as *mut u8;
            unsafe {
                core::ptr::copy_nonoverlapping(src_ptr, dst, copy_len);
            }
            src_ptr = unsafe { src_ptr.add(copy_len) };
            remaining -= copy_len;
            skip = 0;
        }
    }
}

pub struct StorageBlockDevice {
    namespace: NamespaceId,
    capacity_bytes: usize,
    dma: DmaPool,
    seq: AtomicU64,
    lock: Mutex<()>,
}

impl StorageBlockDevice {
    fn submit_io_simple(
        &self,
        opcode: StorageOpcode,
        lba: u64,
        block_count: u32,
        iovs: &[StorageIov],
        caps: Option<&[Capability]>,
    ) -> Result<()> {
        trace_submit_io(b"storage submit_io simple enter");
        let token = self.next_token();
        emit_storage_log("fs_io_simple_submit", |log| {
            log.phase(opcode_label(opcode));
            log.namespace(self.namespace.raw());
            log.token(token);
            log.hex("lba", lba);
            log.dec("blocks", block_count as u64);
        });
        let request = StorageSubmit {
            namespace: self.namespace,
            opcode,
            lba,
            block_count,
            user_token: token,
            iov: iovs,
            caps,
        };
        let seq = match storage_client::submit(&request) {
            Ok(seq) => {
                emit_storage_log("fs_io_simple_submit_ok", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                });
                seq
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] submit_io simple submit err opcode=0x{:x} token=0x{:x} err={:?}",
                    opcode as u32, token, err
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
                let err_str = format!("{:?}", err);
                emit_storage_log("fs_io_simple_submit_err", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.note("error", err_str.as_str());
                });
                return Err(err);
            }
        };
        let submit_seq_msg = format!(
            "[FSDBG] submit_io_simple seq=0x{:016x} opcode=0x{:x}",
            seq, opcode as u32
        );
        storage_client::log_fs_direct_line(submit_seq_msg.as_bytes());
        let serial_msg = format!(
            "[FSDBG] submit_io_simple serial seq=0x{:016x} opcode=0x{:x}",
            seq, opcode as u32
        );
        storage_client::log_serial_unchecked(&[serial_msg.as_bytes()]);
        let submit_simple_msg = format!(
            "[SWDBG] submit_io_simple seq=0x{:016x} opcode=0x{:x}",
            seq, opcode as u32
        );
        storage_client::log_swdbg(&submit_simple_msg);
        trace_submit_io(b"storage submit_io simple before wait_for_seq");
        match self.wait_for_seq(seq) {
            Ok(()) => {
                emit_storage_log("fs_io_simple_wait_ok", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                });
                Ok(())
            }
            Err(err) => {
                let err_str = format!("{:?}", err);
                emit_storage_log("fs_io_simple_wait_err", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                    log.note("error", err_str.as_str());
                });
                Err(err)
            }
        }
    }
    pub fn new(namespace: NamespaceId, capacity_bytes: usize, grant_mask: u32) -> Result<Self> {
        serial_println!(
            "[FSDBG] storage_dev new begin ns=0x{:x} cap_bytes={} mask=0x{:x}",
            namespace.raw(),
            capacity_bytes,
            grant_mask
        );
        storage_client::namespace_grant(namespace, grant_mask)?;
        let dma = match DmaPool::new(STORAGE_QUEUE_MAX_IOV) {
            Ok(dma) => dma,
            Err(err) => {
                serial_println!(
                    "[FSDBG] storage_dev new dma init err={:?} ns=0x{:x}",
                    err,
                    namespace.raw()
                );
                return Err(err);
            }
        };
        serial_println!(
            "[FSDBG] storage_dev new ok ns=0x{:x} cap_bytes={} dma_slots={}",
            namespace.raw(),
            capacity_bytes,
            STORAGE_QUEUE_MAX_IOV
        );
        Ok(Self {
            namespace,
            capacity_bytes,
            dma,
            seq: AtomicU64::new(1),
            lock: Mutex::new(()),
        })
    }

    fn next_token(&self) -> u64 {
        self.seq.fetch_add(1, AtomicOrdering::Relaxed)
    }

    fn check_completion(&self, completion: StorageCompletion) -> Result<()> {
        match completion.status {
            STORAGE_COMPLETION_STATUS_OK => Ok(()),
            STORAGE_COMPLETION_STATUS_INVALID => Err(Error::InvalidArgument),
            STORAGE_COMPLETION_STATUS_PERM => Err(Error::PermissionDenied),
            STORAGE_COMPLETION_STATUS_NOT_FOUND => Err(Error::NotFound),
            STORAGE_COMPLETION_STATUS_IO => Err(Error::IOError),
            _ => Err(Error::IOError),
        }
    }

    fn wait_for_seq(&self, seq: u64) -> Result<()> {
        let wait_enter_msg = format!("[SWDBG] wait_for_seq enter seq=0x{:016x}", seq);
        storage_client::log_swdbg(&wait_enter_msg);
        {
            // 序盤だけシリアルへ直接出す（ハング検出用）
            static SERIAL_WAIT_SEQ_LOG: AtomicUsize = AtomicUsize::new(0);
            let n = SERIAL_WAIT_SEQ_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 {
                serial_println!("[FSDBG] wait_for_seq enter seq=0x{:016x}", seq);
            }
        }
        storage_client::log_fs_direct_line(
            format!("[SUBMITDBG] wait_for_seq enter seq=0x{:016x}", seq).as_bytes(),
        );
        storage_client::emit_storage_log("wait_for_seq_enter", |log| {
            log.seq(seq);
        });
        let force_log = seq <= storage_client::WAIT_SEQ_TRACE_FOCUS_MIN;
        if force_log {
            let msg = format!("[FSDBG] wait_for_seq forced_enter seq=0x{:016x}", seq);
            storage_client::log_fs_direct_line(msg.as_bytes());
        }
        if WAIT_SEQ_DIRECT_COUNT.fetch_add(1, AtomicOrdering::Relaxed) < WAIT_SEQ_DIRECT_LIMIT {
            let msg = format!("[FSDBG] wait_for_seq entry seq=0x{:016x}", seq);
            storage_client::log_fs_direct_line(msg.as_bytes());
        }
        let seq_trace = storage_client::WAIT_SEQ_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        let focus = seq >= storage_client::WAIT_SEQ_TRACE_FOCUS_MIN;
        if focus || seq_trace < storage_client::WAIT_SEQ_TRACE_LIMIT {
            let msg = format!(
                "[FSDBG] wait_for_seq trace enter seq=0x{:016x} sample={}",
                seq,
                seq_trace + 1
            );
            storage_client::log_fs_direct_line(msg.as_bytes());
        }
        storage_client::wait_guard_stats_log_throttled("wait_for_seq-call");
        storage_client::wait_resume_slot_snapshot_log_throttled("wait_for_seq-call");
        log_wait_seq_stage("begin", seq, None);
        log_fs_line_checked(b"storage wait_for_seq begin", "wait_for_seq_begin");
        match storage_client::wait_for_completion(seq) {
            Ok(completion) => {
                {
                    static SERIAL_WAIT_SEQ_OK: AtomicUsize = AtomicUsize::new(0);
                    let n = SERIAL_WAIT_SEQ_OK.fetch_add(1, AtomicOrdering::Relaxed);
                    if n < 8 {
                        serial_println!(
                            "[FSDBG] wait_for_seq ok seq=0x{:016x} status=0x{:04x}",
                            completion.seq_no,
                            completion.status
                        );
                    }
                }
                storage_client::emit_storage_log("wait_for_seq_ok", |log| {
                    log.seq(completion.seq_no);
                    log.status(completion.status as u32);
                });
                log_wait_seq_stage("completion", seq, Some(completion.status));
                let msg = format!(
                    "[FSDBG] wait_for_seq completion seq=0x{:016x} status=0x{:04x} expected=0x{:016x}",
                    completion.seq_no, completion.status, seq
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
                storage_client::log_fs_direct_line(
                    format!(
                        "[SUBMITDBG] wait_for_seq ok seq=0x{:016x} status=0x{:04x}",
                        completion.seq_no, completion.status
                    )
                    .as_bytes(),
                );
                if force_log {
                    let forced = format!(
                        "[FSDBG] wait_for_seq forced_complete seq=0x{:016x} status=0x{:04x}",
                        completion.seq_no, completion.status
                    );
                    storage_client::log_fs_direct_line(forced.as_bytes());
                }
                let wait_ok_msg = format!(
                    "[SWDBG] wait_for_seq ok seq=0x{:016x} status=0x{:04x}\n",
                    completion.seq_no, completion.status
                );
                let _ = storage_client::log_direct(wait_ok_msg.as_bytes());
                log_fs_line_checked(msg.as_bytes(), "wait_for_seq_completion");
                let stats_snapshot = storage_client::wait_guard_stats_snapshot();
                let queue_snapshot = storage_client::queue_state_snapshot(4);
                let pending_sample = queue_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.pending_count)
                    .unwrap_or(0);
                if let Some(ref snapshot) = queue_snapshot {
                    log_wait_seq_queue_snapshot("wait_for_seq_queue_ok", seq, snapshot);
                } else {
                    storage_client::emit_storage_log("wait_for_seq_queue_missing", |log| {
                        log.seq(seq);
                        log.bool_flag("available", false);
                    });
                }
                storage_client::emit_storage_log("wait_for_seq_summary_ok", |log| {
                    log.seq(completion.seq_no);
                    log.status(completion.status as u32);
                    log.wait_seq(stats_snapshot.wait_seq);
                    log.bool_flag("wait_active", stats_snapshot.wait_active);
                    log.dec("cache_len", stats_snapshot.cache_len as u64);
                    log.dec("pending_sample", pending_sample as u64);
                });
                let summary = format!(
                    "[FSDBG] wait_for_seq summary_ok seq=0x{:016x} status=0x{:04x} wait_seq=0x{:016x} wait_active={} cache_len={} pending_sample={}",
                    completion.seq_no,
                    completion.status,
                    stats_snapshot.wait_seq,
                    stats_snapshot.wait_active as u8,
                    stats_snapshot.cache_len,
                    pending_sample
                );
                storage_client::log_fs_direct_line(summary.as_bytes());
                storage_client::log_fs_direct_line(
                    format!(
                        "[FSDBG] wait_for_seq ok seq=0x{:016x} status=0x{:04x} pending_sample={}",
                        completion.seq_no, completion.status, pending_sample
                    )
                    .as_bytes(),
                );
                if let Some(ref snapshot) = queue_snapshot {
                    let mut detail = format!(
                        "[FSDBG] wait_for_seq queue_ok head={} tail={} seq=0x{:016x} pending_sample={}",
                        snapshot.head, snapshot.tail, snapshot.seq, snapshot.pending_count
                    );
                    for sample in snapshot.slots.iter().take(4) {
                        detail.push_str(&format!(
                            " [{}:0x{:08x}/0x{:016x}/0x{:016x}]",
                            sample.index, sample.status, sample.seq, sample.user_token
                        ));
                    }
                    storage_client::log_fs_direct_line(detail.as_bytes());
                }
                let status = completion.status;
                let result = self.check_completion(completion);
                if result.is_ok() {
                    log_wait_seq_stage("ok", seq, Some(status));
                }
                result
            }
            Err(err) => {
                log_wait_seq_stage("err", seq, None);
                {
                    static SERIAL_WAIT_SEQ_ERR: AtomicUsize = AtomicUsize::new(0);
                    let n = SERIAL_WAIT_SEQ_ERR.fetch_add(1, AtomicOrdering::Relaxed);
                    if n < 8 {
                        serial_println!(
                            "[FSDBG] wait_for_seq err seq=0x{:016x} err={:?}",
                            seq,
                            err
                        );
                    }
                }
                if WAIT_SEQ_DIRECT_COUNT.fetch_add(1, AtomicOrdering::Relaxed)
                    < WAIT_SEQ_DIRECT_LIMIT
                {
                    let msg = format!(
                        "[FSDBG] wait_for_seq direct err seq=0x{:016x} err={:?}",
                        seq, err
                    );
                    storage_client::log_fs_direct_line(msg.as_bytes());
                }
                let wait_err_msg = format!(
                    "[SWDBG] wait_for_seq err seq=0x{:016x} err={:?}\n",
                    seq, err
                );
                let _ = storage_client::log_direct(wait_err_msg.as_bytes());
                if force_log {
                    let forced = format!(
                        "[FSDBG] wait_for_seq forced_err seq=0x{:016x} err={:?}",
                        seq, err
                    );
                    storage_client::log_fs_direct_line(forced.as_bytes());
                }
                let msg = format!("[FSDBG] wait_for_seq err seq=0x{:016x} err={:?}", seq, err);
                log_fs_line_checked(msg.as_bytes(), "wait_for_seq_error");
                let stats_snapshot = storage_client::wait_guard_stats_snapshot();
                let queue_snapshot = storage_client::queue_state_snapshot(4);
                let pending_sample = queue_snapshot
                    .as_ref()
                    .map(|snapshot| snapshot.pending_count)
                    .unwrap_or(0);
                let err_note = format!("{:?}", err);
                storage_client::emit_storage_log("wait_for_seq_err", |log| {
                    log.seq(seq);
                    log.wait_seq(stats_snapshot.wait_seq);
                    log.bool_flag("wait_active", stats_snapshot.wait_active);
                    log.dec("cache_len", stats_snapshot.cache_len as u64);
                    log.dec("pending_sample", pending_sample as u64);
                    log.note("error", &err_note);
                });
                let summary = format!(
                    "[FSDBG] wait_for_seq summary_err seq=0x{:016x} err={:?} wait_seq=0x{:016x} wait_active={} cache_len={} pending_sample={}",
                    seq,
                    err,
                    stats_snapshot.wait_seq,
                    stats_snapshot.wait_active as u8,
                    stats_snapshot.cache_len,
                    pending_sample
                );
                storage_client::emit_storage_log("wait_for_seq_summary_err", |log| {
                    log.seq(seq);
                    log.wait_seq(stats_snapshot.wait_seq);
                    log.bool_flag("wait_active", stats_snapshot.wait_active);
                    log.dec("cache_len", stats_snapshot.cache_len as u64);
                    log.dec("pending_sample", pending_sample as u64);
                    log.note("error", &err_note);
                });
                storage_client::log_fs_direct_line(summary.as_bytes());
                storage_client::log_fs_direct_line(
                    format!(
                        "[FSDBG] wait_for_seq err seq=0x{:016x} err={:?} pending_sample={}",
                        seq, err, pending_sample
                    )
                    .as_bytes(),
                );
                if let Some(ref snapshot) = queue_snapshot {
                    log_wait_seq_queue_snapshot("wait_for_seq_queue_err", seq, snapshot);
                    let mut detail = format!(
                        "[FSDBG] wait_for_seq queue_err head={} tail={} seq=0x{:016x} pending_sample={}",
                        snapshot.head, snapshot.tail, snapshot.seq, snapshot.pending_count
                    );
                    for sample in snapshot.slots.iter().take(4) {
                        detail.push_str(&format!(
                            " [{}:0x{:08x}/0x{:016x}/0x{:016x}]",
                            sample.index, sample.status, sample.seq, sample.user_token
                        ));
                    }
                    storage_client::log_fs_direct_line(detail.as_bytes());
                } else {
                    storage_client::emit_storage_log("wait_for_seq_queue_missing", |log| {
                        log.seq(seq);
                        log.bool_flag("available", false);
                    });
                }
                let completion_lost = matches!(&err, Error::NotFound);
                if completion_lost {
                    match try_recover_wait_for_seq_notfound(seq) {
                        Ok(Some(recovered)) => {
                            let status = recovered.status;
                            storage_client::log_fs_direct_line(
                                format!(
                                    "[FSDBG] wait_for_seq recovered_after_notfound seq=0x{:016x} status=0x{:04x}",
                                    recovered.seq_no,
                                    status
                                )
                                .as_bytes(),
                            );
                            storage_client::emit_storage_log(
                                "wait_for_seq_recovered_after_notfound",
                                |log| {
                                    log.seq(recovered.seq_no);
                                    log.status(status as u32);
                                },
                            );
                            let result = self.check_completion(recovered);
                            if result.is_ok() {
                                log_wait_seq_stage("recovered", seq, Some(status));
                            }
                            return result;
                        }
                        Ok(None) => {}
                        Err(recover_err) => {
                            storage_client::log_fs_direct_line(
                                format!(
                                    "[FSDBG] wait_for_seq notfound_recovery_err seq=0x{:016x} err={:?}",
                                    seq, recover_err
                                )
                                .as_bytes(),
                            );
                            storage_client::emit_storage_log(
                                "wait_for_seq_notfound_recovery_err",
                                |log| {
                                    log.seq(seq);
                                    log.note("error", format!("{:?}", recover_err).as_str());
                                },
                            );
                        }
                    }
                }
                if completion_lost {
                    if let Some(ref snapshot) = queue_snapshot {
                        storage_client::log_fs_direct_line(
                            format!(
                                "[FSDBG] wait_for_seq completion_lost seq=0x{:016x} pending_sample={} head={} tail={} qseq=0x{:016x}",
                                seq,
                                pending_sample,
                                snapshot.head,
                                snapshot.tail,
                                snapshot.seq
                            )
                            .as_bytes(),
                        );
                    } else {
                        storage_client::log_fs_direct_line(
                            format!(
                                "[FSDBG] wait_for_seq completion_lost seq=0x{:016x} pending_sample={} queue=missing",
                                seq, pending_sample
                            )
                            .as_bytes(),
                        );
                    }
                    storage_client::emit_storage_log("wait_for_seq_completion_lost", |log| {
                        log.seq(seq);
                        log.wait_seq(stats_snapshot.wait_seq);
                        log.bool_flag("wait_active", stats_snapshot.wait_active);
                        log.dec("cache_len", stats_snapshot.cache_len as u64);
                        log.dec("pending_sample", pending_sample as u64);
                        log.note("error", "NotFound");
                        log.note("propagated_error", "IOError");
                    });
                }
                let propagated_err = if completion_lost { Error::IOError } else { err };
                Err(propagated_err)
            }
        }
    }

    fn submit_io(
        &self,
        opcode: StorageOpcode,
        lba: u64,
        block_count: u32,
        iovs: &[StorageIov],
        caps: Option<&[Capability]>,
    ) -> Result<()> {
        if STORAGE_COMPLETION_SIMPLE_MODE {
            emit_storage_log("fs_io_simple_path", |log| {
                log.phase(opcode_label(opcode));
                log.namespace(self.namespace.raw());
                log.hex("lba", lba);
                log.dec("blocks", block_count as u64);
            });
            return self.submit_io_simple(opcode, lba, block_count, iovs, caps);
        }
        trace_submit_io(b"storage submit_io enter");
        let submit_log_fail_before = storage_client::log_failure_count();
        let mut wait_guard = StorageWaitGuard::new();
        let token = self.next_token();
        emit_storage_log("fs_io_submit", |log| {
            log.phase(opcode_label(opcode));
            log.namespace(self.namespace.raw());
            log.token(token);
            log.hex("lba", lba);
            log.dec("blocks", block_count as u64);
            log.bool_flag("simple_mode", STORAGE_COMPLETION_SIMPLE_MODE);
        });
        let submit_result = match opcode {
            StorageOpcode::Read => storage_client::submit_with_guard(
                &StorageSubmit {
                    namespace: self.namespace,
                    opcode: StorageOpcode::Read,
                    lba,
                    block_count,
                    user_token: token,
                    iov: iovs,
                    caps,
                },
                &mut wait_guard,
            ),
            StorageOpcode::Write => storage_client::submit_with_guard(
                &StorageSubmit {
                    namespace: self.namespace,
                    opcode: StorageOpcode::Write,
                    lba,
                    block_count,
                    user_token: token,
                    iov: iovs,
                    caps,
                },
                &mut wait_guard,
            ),
            StorageOpcode::Flush => storage_client::submit_with_guard(
                &StorageSubmit {
                    namespace: self.namespace,
                    opcode: StorageOpcode::Flush,
                    lba: 0,
                    block_count: 0,
                    user_token: token,
                    iov: iovs,
                    caps,
                },
                &mut wait_guard,
            ),
            StorageOpcode::Identify => Err(Error::InvalidArgument),
        };
        let seq = match submit_result {
            Ok(seq) => {
                log_submit_stage("post_submit", seq, token, opcode);
                submit_io_direct_log("post_submit", seq, token, opcode);
                emit_storage_log("fs_io_submit_ok", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                });
                seq
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] submit_io submit err opcode=0x{:x} token=0x{:x} err={:?}",
                    opcode as u32, token, err
                );
                storage_client::log_fs_line(msg.as_bytes());
                submit_io_direct_log("submit_err", 0, token, opcode);
                let err_str = format!("{:?}", err);
                emit_storage_log("fs_io_submit_err", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.note("error", err_str.as_str());
                });
                return Err(err);
            }
        };
        {
            let msg = format!(
                "[FSDBG] submit_io seq=0x{:016x} token=0x{:016x} opcode=0x{:x}",
                seq, token, opcode as u32
            );
            storage_client::log_fs_line(msg.as_bytes());
        }
        let submit_log_fail_after = storage_client::log_failure_count();
        if submit_log_fail_after > submit_log_fail_before {
            let msg = format!(
                "[FSDBG] submit_io log failure stage=post_submit opcode=0x{:x} before={} after={}",
                opcode as u32, submit_log_fail_before, submit_log_fail_after
            );
            storage_client::log_fs_direct_line(msg.as_bytes());
        }
        trace_submit_io(b"storage submit_io post submit");
        trace_submit_io(b"storage submit_io before wait_for_seq");
        if !STORAGE_COMPLETION_SIMPLE_MODE {
            storage_client::log_fs_direct_line(
                format!(
                    "[FSDBG] submit_io wait_for_seq begin seq=0x{:016x} opcode=0x{:x}",
                    seq, opcode as u32
                )
                .as_bytes(),
            );
        }
        let wait_call = format!(
            "[FSDBG] submit_io wait_for_seq call seq=0x{:x} token=0x{:x} opcode=0x{:x}",
            seq, token, opcode as u32
        );
        storage_client::log_fs_direct_line(wait_call.as_bytes());
        submit_io_direct_log("wait_begin", seq, token, opcode);
        log_submit_stage("wait_begin", seq, token, opcode);
        emit_storage_log("fs_io_wait_begin", |log| {
            log.phase(opcode_label(opcode));
            log.namespace(self.namespace.raw());
            log.token(token);
            log.seq(seq);
        });
        {
            let msg = format!(
                "[FSDBG] submit_io wait_begin seq=0x{:016x} token=0x{:016x} opcode=0x{:x}",
                seq, token, opcode as u32
            );
            storage_client::log_fs_line(msg.as_bytes());
        }
        let result = match self.wait_for_seq(seq) {
            Ok(()) => {
                trace_submit_io(b"storage submit_io wait complete");
                let after_wait_fail = storage_client::log_failure_count();
                if after_wait_fail > submit_log_fail_after {
                    let msg = format!(
                        "[FSDBG] submit_io wait_for_seq log increment seq=0x{:x} before={} after={}",
                        seq, submit_log_fail_after, after_wait_fail
                    );
                    storage_client::log_fs_direct_line(msg.as_bytes());
                }
                submit_io_direct_log("wait_ok", seq, token, opcode);
                log_submit_stage("wait_ok", seq, token, opcode);
                if !STORAGE_COMPLETION_SIMPLE_MODE {
                    storage_client::log_fs_direct_line(
                        format!(
                            "[FSDBG] submit_io wait_for_seq ok seq=0x{:016x} opcode=0x{:x}",
                            seq, opcode as u32
                        )
                        .as_bytes(),
                    );
                }
                let msg = format!(
                    "[FSDBG] submit_io wait_ok seq=0x{:016x} token=0x{:016x} opcode=0x{:x}",
                    seq, token, opcode as u32
                );
                storage_client::log_fs_line(msg.as_bytes());
                emit_storage_log("fs_io_wait_ok", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                });
                Ok(())
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] storage submit_io wait err seq=0x{:x} err={:?}",
                    seq, err
                );
                storage_client::log_fs_line(msg.as_bytes());
                submit_io_direct_log("wait_err", seq, token, opcode);
                log_submit_stage("wait_err", seq, token, opcode);
                let msg = format!(
                    "[FSDBG] submit_io wait_err seq=0x{:016x} token=0x{:016x} opcode=0x{:x} err={:?}",
                    seq, token, opcode as u32, err
                );
                storage_client::log_fs_line(msg.as_bytes());
                if !STORAGE_COMPLETION_SIMPLE_MODE {
                    storage_client::log_fs_direct_line(
                        format!(
                            "[FSDBG] submit_io wait_for_seq err seq=0x{:016x} opcode=0x{:x} err={:?}",
                            seq,
                            opcode as u32,
                            err
                        )
                        .as_bytes(),
                    );
                }
                let err_str = format!("{:?}", err);
                emit_storage_log("fs_io_wait_err", |log| {
                    log.phase(opcode_label(opcode));
                    log.namespace(self.namespace.raw());
                    log.token(token);
                    log.seq(seq);
                    log.note("error", err_str.as_str());
                });
                Err(err)
            }
        };
        drop(wait_guard);
        result
    }

    fn submit_io_with_caps_fallback(
        &self,
        opcode: StorageOpcode,
        lba: u64,
        block_count: u32,
        iovs: &[StorageIov],
        caps: &[Capability],
    ) -> Result<()> {
        let caps_ref = if caps.is_empty() { None } else { Some(caps) };
        let res = self.submit_io(opcode, lba, block_count, iovs, caps_ref);
        if let Err(err) = res {
            if !caps.is_empty() && matches!(err, Error::InvalidArgument | Error::PermissionDenied) {
                let msg = format!(
                    "[FSDBG] submit_io caps rejected opcode=0x{:x} lba=0x{:x} blocks={} err={:?}",
                    opcode as u32, lba, block_count, err
                );
                storage_client::log_fs_line(msg.as_bytes());
            }
            return Err(err);
        }
        Ok(())
    }

    fn flush(&self) -> Result<()> {
        self.submit_io(StorageOpcode::Flush, 0, 0, &[], None)
    }

    fn plan_chunk(&self, offset: usize, remaining: usize) -> (usize, usize, usize, u64, u32) {
        let sector_offset = offset % SECTOR_SIZE;
        let mut chunk = remaining.min(MAX_DMA_BYTES);
        let mut dma_bytes = align_up(sector_offset + chunk, SECTOR_SIZE);
        while dma_bytes > MAX_DMA_BYTES && chunk > 0 {
            let overshoot = dma_bytes - MAX_DMA_BYTES;
            let reduce = overshoot.min(chunk);
            chunk -= reduce;
            dma_bytes = align_up(sector_offset + chunk, SECTOR_SIZE);
        }
        let start_sector = offset / SECTOR_SIZE;
        let block_count = (dma_bytes / SECTOR_SIZE) as u32;
        (
            chunk,
            dma_bytes,
            sector_offset,
            start_sector as u64,
            block_count,
        )
    }

    fn read_internal(&self, offset: usize, buf: &mut [u8]) -> Result<()> {
        let mut remaining = buf.len();
        let mut cursor = offset;
        let mut dst_offset = 0usize;
        let mut chunk_idx = 0usize;
        while remaining > 0 {
            chunk_idx = chunk_idx.saturating_add(1);
            let (chunk, dma_bytes, sector_offset, start_sector, block_count) =
                self.plan_chunk(cursor, remaining);
            let detail = format!(
                "[FSDBG] submit_io plan chunk={} dma_bytes={} sector_offset={} lba={} blocks={}",
                chunk, dma_bytes, sector_offset, start_sector, block_count
            );
            storage_client::log_fs_direct_line(detail.as_bytes());
            let (iovs, caps) = self
                .dma
                .prepare_iovs(dma_bytes)
                .ok_or(Error::InvalidArgument)?;
            for (idx, iov) in iovs.iter().enumerate() {
                let msg = format!(
                    "[FSDBG] submit_io iov idx={} phys=0x{:x} len={}",
                    idx, iov.phys_addr, iov.len
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
            }
            let trace_slot = READ_IO_TRACE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            let should_trace = trace_slot < READ_IO_TRACE_LIMIT;
            self.submit_io_with_caps_fallback(
                StorageOpcode::Read,
                start_sector,
                block_count,
                &iovs,
                caps.as_slice(),
            )
            .inspect_err(|&err| {
                let always_log = matches!(err, Error::WouldBlock);
                if should_trace || always_log {
                    let msg = format!(
                        "[FSDBG] storage_dev read chunk err idx={} offset=0x{:x} len={} blocks={} err={:?}",
                        chunk_idx, cursor, chunk, block_count, err
                    );
                    storage_client::log_fs_line(msg.as_bytes());
                }
                if always_log {
                    let stats = storage_client::wait_guard_stats_snapshot();
                    let msg = format!(
                        "[FSDBG] storage_dev read would_block seq=0x{:016x} wait_active={} cache_len={} conflicts={}",
                        stats.wait_seq,
                        stats.wait_active as u8,
                        stats.cache_len,
                        stats.conflict_count
                    );
                    storage_client::log_fs_line(msg.as_bytes());
                }
            })?;
            trace_submit_io(b"storage submit_io post submit");
            if should_trace {
                let msg = format!(
                    "[FSDBG] storage_dev read chunk complete idx={} offset=0x{:x} len={} blocks={}",
                    chunk_idx, cursor, chunk, block_count
                );
                storage_client::log_fs_line(msg.as_bytes());
            }
            self.dma.copy_from_dma(
                &iovs,
                sector_offset,
                &mut buf[dst_offset..dst_offset + chunk],
            );
            cursor += chunk;
            dst_offset += chunk;
            remaining -= chunk;
        }
        Ok(())
    }

    fn write_internal(&self, offset: usize, buf: &[u8]) -> Result<()> {
        let mut remaining = buf.len();
        let mut cursor = offset;
        let mut src_offset = 0usize;
        let mut chunk_idx = 0usize;
        while remaining > 0 {
            chunk_idx = chunk_idx.saturating_add(1);
            let (chunk, dma_bytes, sector_offset, start_sector, block_count) =
                self.plan_chunk(cursor, remaining);
            let chunk_log = format!(
                "[FSDBG] storage_dev write chunk idx={} offset=0x{:x} len={} blocks={} sector_offset={}",
                chunk_idx, cursor, chunk, block_count, sector_offset
            );
            storage_client::log_fs_direct_line(chunk_log.as_bytes());
            let (iovs, caps) = self
                .dma
                .prepare_iovs(dma_bytes)
                .ok_or(Error::InvalidArgument)?;
            let full_sector = sector_offset == 0 && (chunk % SECTOR_SIZE == 0);
            if !full_sector {
                let read_log = format!(
                    "[FSDBG] storage_dev write chunk prefill idx={} offset=0x{:x} blocks={} sector_offset={}",
                    chunk_idx, cursor, block_count, sector_offset
                );
                storage_client::log_fs_direct_line(read_log.as_bytes());
                match self.submit_io_with_caps_fallback(
                    StorageOpcode::Read,
                    start_sector,
                    block_count,
                    &iovs,
                    caps.as_slice(),
                ) {
                    Ok(()) => {
                        let read_done = format!(
                            "[FSDBG] storage_dev write chunk prefill complete idx={} offset=0x{:x}",
                            chunk_idx, cursor
                        );
                        storage_client::log_fs_direct_line(read_done.as_bytes());
                    }
                    Err(Error::NotFound) => {
                        // Fresh/uninitialized sectors may report NotFound on prefill read.
                        // Treat them as zeroed so partial writes can proceed safely.
                        let miss = format!(
                            "[FSDBG] storage_dev write chunk prefill miss idx={} offset=0x{:x} blocks={} -> zero_fill",
                            chunk_idx, cursor, block_count
                        );
                        storage_client::log_fs_line(miss.as_bytes());
                        self.dma.fill(&iovs, 0);
                    }
                    Err(err) => return Err(err),
                }
            } else {
                self.dma.fill(&iovs, 0);
            }
            self.dma
                .copy_to_dma(&iovs, sector_offset, &buf[src_offset..src_offset + chunk]);
            let write_log = format!(
                "[FSDBG] storage_dev write chunk submit idx={} offset=0x{:x} len={} blocks={}",
                chunk_idx, cursor, chunk, block_count
            );
            storage_client::log_fs_direct_line(write_log.as_bytes());
            self.submit_io_with_caps_fallback(
                StorageOpcode::Write,
                start_sector,
                block_count,
                &iovs,
                caps.as_slice(),
            )?;
            let write_done = format!(
                "[FSDBG] storage_dev write chunk complete idx={} offset=0x{:x}",
                chunk_idx, cursor
            );
            storage_client::log_fs_direct_line(write_done.as_bytes());
            cursor += chunk;
            src_offset += chunk;
            remaining -= chunk;
        }
        storage_client::log_fs_direct_line(b"[FSDBG] storage_dev flush begin");
        match self.flush() {
            Ok(()) => {
                storage_client::log_fs_direct_line(b"[FSDBG] storage_dev flush ok");
                Ok(())
            }
            Err(err) => {
                let msg = format!("[FSDBG] storage_dev flush err={:?}", err);
                storage_client::log_fs_direct_line(msg.as_bytes());
                Err(err)
            }
        }
    }
}

mod block;

pub use block::*;
