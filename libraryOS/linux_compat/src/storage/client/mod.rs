extern crate alloc;

use self::submit::{
    COMPLETION_CACHE, completion_cache_push, force_drain_completions_to_cache,
    poll_completion_kernel_only, rearm_completion_force_pop,
};
use self::wait::{log_wait_guard_stats, wait_resume_entry};
use super::log as storage_log;
use crate::api::STORAGE_IPC_SUBMIT_RETURN_COUNT;
use crate::{
    Error, Result, storage_completion_poll, storage_get_pid, storage_ipc_submit,
    storage_namespace_grant, sys_exo_sched_handoff, sys_route_set, sys_sched_set_next, sys_write,
};
use abi::namespace::NamespaceId;
use abi::storage::{
    STORAGE_IOV_FLAG_HAS_CAP, STORAGE_IPC_FLAG_HAS_CAPS, STORAGE_QUEUE_MAX_IOV,
    STORAGE_QUEUE_STATUS_EMPTY, StorageCompletion, StorageIov, StorageIpcRequestHeader,
    StorageOpcode, StorageQueueDebugSlot, StorageQueueDmaInfo, StorageWaitResumeSlot,
    StorageWaitResumeState,
};
use alloc::{collections::VecDeque, format, string::String, vec::Vec};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use core::arch::asm;
use core::cmp::min;
use core::num::NonZeroU64;
#[cfg(not(test))]
use core::ptr;
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};
#[cfg(not(test))]
use libos_common::mem::{MmapFlags, MmapProt};
use libos_common::task::WaitSet;
use libos_common::{STDERR_FD, STDOUT_FD, cap::Capability};
use spin::{Mutex, Once};

const LOG_PREFIX: &[u8] = b"[FS] ";
#[cfg(not(test))]
const WAIT_RESUME_SLOT_PAGE_LEN: usize = 4096;
const IDENTIFY_TRACE_ENABLED: bool = false;
const STORAGELOG_COMPONENT: &str = storage_log::COMPONENT_DISPLAYOS;
// StorageOS が初回起動直後に CPU をほとんど確保できない退行を避ける。
// Scheduler handoff は blocking wait helper だけに閉じ、async submit は ready hint までにする。
const DEFAULT_STORAGE_HANDOFF_QUANTUM_TICKS: u32 = 64;

pub(crate) fn emit_storage_log(
    event: &str,
    build: impl FnOnce(&mut storage_log::StorageLogBuilder),
) {
    if !STORAGE_TRACE_ENABLED {
        let _ = event;
        return;
    }
    crate::unified_log::emit_storage_log(STORAGELOG_COMPONENT, event, build);
}

fn emit_slot_log(
    event: &str,
    seq: u64,
    rsp: usize,
    rip: usize,
    slot: Option<&StorageWaitResumeSlot>,
) {
    emit_storage_log(event, |log| {
        log.seq(seq);
        log.hex("rsp", rsp as u64);
        log.hex("rip", rip as u64);
        if let Some(slot) = slot {
            log.dec("slot_state", wait_resume_slot_state(slot) as u64);
            log.hex(
                "slot_request_seq",
                slot.request_seq.load(AtomicOrdering::Acquire),
            );
            log.hex(
                "slot_applied_seq",
                slot.applied_seq.load(AtomicOrdering::Acquire),
            );
            log.hex(
                "slot_request_entry",
                slot.request_entry.load(AtomicOrdering::Acquire),
            );
            log.hex(
                "slot_request_stack",
                slot.request_stack.load(AtomicOrdering::Acquire),
            );
        } else {
            log.bool_flag("slot_present", false);
        }
    });
}

fn emit_wait_active_log_with(
    event: &str,
    new_value: bool,
    seq_override: Option<u64>,
    build: impl FnOnce(&mut storage_log::StorageLogBuilder),
) {
    let seq_snapshot =
        seq_override.unwrap_or_else(|| WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire));
    let wait_rsp_snapshot = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let wait_rip_snapshot = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    let guard_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
    let conflict_count = WAIT_RESUME_CONFLICT_COUNT.load(AtomicOrdering::Relaxed);
    emit_storage_log(event, |log| {
        log.seq(seq_snapshot);
        log.hex("wait_rsp", wait_rsp_snapshot as u64);
        log.hex("wait_rip", wait_rip_snapshot as u64);
        log.guard_id(guard_id);
        log.bool_flag("wait_active", new_value);
        log.dec("conflicts", conflict_count);
        build(log);
    });
}

static LOG_FAILURE_COUNT: AtomicUsize = AtomicUsize::new(0);
static SWAP_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static STORAGE_PID_CACHE: AtomicU32 = AtomicU32::new(0);
static STORAGE_PID_CONFIRMED: AtomicBool = AtomicBool::new(false);
static STORAGE_PID_FALLBACK_LOGGED: AtomicBool = AtomicBool::new(false);
static LAST_WAIT_RESUME_SEQ: AtomicU64 = AtomicU64::new(0);
static LAST_WAIT_RESUME_SP: AtomicUsize = AtomicUsize::new(0);
static IDENTIFY_TRY_FINISH_FSDBG_COUNT: AtomicUsize = AtomicUsize::new(0);
const IDENTIFY_TRY_FINISH_FSDBG_LIMIT: usize = 64;
const SUBMIT_TRACE_LIMIT: usize = 16;
static SUBMIT_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
static CURRENT_RESUME_ENTRY: AtomicUsize = AtomicUsize::new(0);
static CURRENT_RESUME_STACK: AtomicUsize = AtomicUsize::new(0);
// The initial shared state must not point into either executable's rodata.
// Resolve the label only when a caller actually asks for the initial context.
static CURRENT_RESUME_CONTEXT: Mutex<Option<ResumeContext>> = Mutex::new(None);
static WAIT_RESUME_ACTIVE: AtomicBool = AtomicBool::new(false);
static WAIT_RESUME_RSP: AtomicUsize = AtomicUsize::new(0);
static WAIT_RESUME_RIP: AtomicUsize = AtomicUsize::new(0);
static WAIT_RESUME_SEQ: AtomicU64 = AtomicU64::new(0);
static WAIT_GUARD_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_GUARD_TRACE_LIMIT: usize = 8;
const WAIT_GUARD_FINALIZE_LOG_LIMIT: u64 = 8;
const WAIT_GUARD_STATS_THROTTLE_LIMIT: u64 = 256;
const WAIT_RESUME_SLOT_SNAPSHOT_LIMIT: u64 = 256;
static WAIT_GUARD_STATS_THROTTLE_COUNT: AtomicU64 = AtomicU64::new(0);
static WAIT_RESUME_SLOT_SNAPSHOT_THROTTLE_COUNT: AtomicU64 = AtomicU64::new(0);
static COMPLETION_CACHE_SNAPSHOT_FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
const COMPLETION_CACHE_SNAPSHOT_FALLBACK_LOG_LIMIT: u64 = 16;
static IDENTIFY_START_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const IDENTIFY_START_TRACE_LIMIT: usize = 4;
const IDENTIFY_START_DIRECT_LOG_LIMIT: u64 = 16;
const IDENTIFY_START_DIRECT_TRACE: bool = true;
static WAIT_GUARD_ACTIVATE_COUNT: AtomicUsize = AtomicUsize::new(0);
static WAIT_GUARD_SKIP_COUNT: AtomicUsize = AtomicUsize::new(0);
static WAIT_GUARD_DROP_COUNT: AtomicUsize = AtomicUsize::new(0);
static WAIT_GUARD_RELEASE_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_GUARD_RELEASE_LOG_LIMIT: usize = 16;
static WAIT_RESUME_SLOT: Once<Option<&'static StorageWaitResumeSlot>> = Once::new();
#[cfg(not(test))]
static WAIT_RESUME_SLOT_FAIL_COUNT: AtomicUsize = AtomicUsize::new(0);
static STORAGE_QUEUE_READY_CONFIRMED: AtomicBool = AtomicBool::new(false);
const QUEUE_READY_WAIT_LIMIT: usize = 2048;
const QUEUE_READY_LOG_INTERVAL: usize = 128;
const WAIT_GUARD_FORCE_FALLBACK_PRE_FINALIZE: bool = false;
const WAIT_GUARD_FORCE_PANIC_AFTER_SUBMIT: bool = false;
const WAIT_GUARD_FORCE_PANIC_ON_FINALIZE_ENTRY: bool = false;
const WAIT_GUARD_FORCE_PANIC_POST_SUBMIT: bool = false;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResumeContext {
    Wait,
    StorageOs,
    DisplayOs,
    Gui,
    Other(&'static str),
}

impl ResumeContext {
    #[inline(always)]
    pub fn label(self) -> &'static str {
        match self {
            ResumeContext::Wait => "wait",
            ResumeContext::StorageOs => "storageos",
            ResumeContext::DisplayOs => "displayos",
            ResumeContext::Gui => "gui",
            ResumeContext::Other(label) => label,
        }
    }

    #[inline(always)]
    pub fn inferred_from_file(file: &'static str) -> Self {
        if file.contains("storage/client.rs") || file.contains("storage_client.rs") {
            ResumeContext::Wait
        } else if file.contains("storageos") {
            ResumeContext::StorageOs
        } else if file.contains("displayos") {
            ResumeContext::DisplayOs
        } else if file.contains("gui") {
            ResumeContext::Gui
        } else {
            ResumeContext::Other("other")
        }
    }
}

mod submit;
mod wait;

pub use submit::*;
pub use wait::*;

#[derive(Clone, Copy)]
struct SwapLedgerEntry {
    token: u64,
    pfn: u32,
    dirty: bool,
    offset: u64,
}

static SWAP_LEDGER: Mutex<VecDeque<SwapLedgerEntry>> = Mutex::new(VecDeque::new());
const SWAP_LEDGER_MAX: usize = 1024;
static WAIT_COMPLETION_DIRECT_COUNT: AtomicU64 = AtomicU64::new(0);
const WAIT_COMPLETION_DIRECT_LIMIT: u64 = 64;
const WAIT_COMPLETION_DIRECT_SUMMARY_INTERVAL: u64 = 2048;
static SUBMIT_SAMPLE_IDX: AtomicUsize = AtomicUsize::new(0);
static WAIT_COMPLETION_SAMPLE_IDX: AtomicUsize = AtomicUsize::new(0);
static WAIT_COMPLETION_CALL_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_COMPLETION_CALL_TRACE_LIMIT: usize = 64;
static WAIT_COMPLETION_ATTEMPT_SAMPLE: AtomicUsize = AtomicUsize::new(0);
const SUBMIT_INFLIGHT_LOG_LIMIT: u64 = 8;
const SUBMIT_INFLIGHT_TRACE: bool = false;
static SUBMIT_INFLIGHT_COUNT: AtomicU64 = AtomicU64::new(0);
pub const STORAGE_IPC_SUBMIT_VERBOSE: bool = STORAGE_TRACE_ENABLED;
static WAIT_COMPLETION_SIMPLE_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
const WAIT_COMPLETION_SIMPLE_TRACE_LIMIT: usize = 32;
const WAIT_COMPLETION_SIMPLE_TRACE_FOCUS_MIN: u64 = 3;
pub(crate) static WAIT_SEQ_TRACE_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) const WAIT_SEQ_TRACE_LIMIT: usize = 64;
pub(crate) const WAIT_SEQ_TRACE_FOCUS_MIN: u64 = 3;
static IDENTIFY_TRY_FINISH_CALL_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_TRY_FINISH_CACHE_HIT_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_TRY_FINISH_POLL_MATCH_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_TRY_FINISH_POLL_MISS_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_TRY_FINISH_NOTFOUND_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_TRY_FINISH_ERROR_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_RESUME_WARNED: AtomicBool = AtomicBool::new(false);
static WAIT_GUARD_DEBUG_ID: AtomicU64 = AtomicU64::new(1);
static COMPLETION_FORCE_POP_SEQ1_ONCE: AtomicBool = AtomicBool::new(true);
// NotFound 回復時に completion を十分に回収できるよう、drain 上限を拡張する。
// (queue depth 近辺まで一度に回収しないと、順不同 completion で target seq を取り逃がしやすい)
const FORCE_COMPLETION_DRAIN_LIMIT: usize = 128;
static FORCE_COMPLETION_DRAIN_TOTAL: AtomicU64 = AtomicU64::new(0);
static COMPLETION_FORCE_POP_REARM_COUNT: AtomicU64 = AtomicU64::new(0);
static WAIT_GUARD_ACTIVE_DEBUG_ID: AtomicU64 = AtomicU64::new(0);
static WAIT_RESUME_CONFLICT_COUNT: AtomicU64 = AtomicU64::new(0);
static WAIT_RESUME_RECOVERY_COUNT: AtomicU64 = AtomicU64::new(0);
static WAIT_RESUME_RECOVERY_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static WAIT_GUARD_FINALIZE_COUNT: AtomicU64 = AtomicU64::new(0);
static IDENTIFY_START_CALL_COUNT: AtomicU64 = AtomicU64::new(0);
static SUBMIT_GUARD_SNAPSHOT_COUNT: AtomicUsize = AtomicUsize::new(0);
const SUBMIT_GUARD_SNAPSHOT_LIMIT: usize = 32;

const WAIT_RESUME_CONFLICT_RECOVERY_INTERVAL: u64 = 1;
// wait_guard を経由せず単純な submit+poll で完結させる簡易モード。
// aarch64 カーネル実行では completion lost 回避のため既定で simple path を使う。
pub(crate) const STORAGE_COMPLETION_SIMPLE_MODE: bool = cfg!(any(
    target_arch = "x86_64",
    all(target_arch = "aarch64", target_os = "none")
));

#[derive(Clone, Copy, Debug)]
pub struct WaitGuardStatsSnapshot {
    pub activate: usize,
    pub skip: usize,
    pub drop_count: usize,
    pub wait_seq: u64,
    pub wait_active: bool,
    pub wait_rsp: usize,
    pub wait_rip: usize,
    pub active_debug_id: u64,
    pub conflict_count: u64,
    pub recovery_count: u64,
    pub drain_total: u64,
    pub force_pop_rearm: u64,
    pub cache_len: usize,
}

pub fn wait_guard_stats_snapshot() -> WaitGuardStatsSnapshot {
    let cache_len = completion_cache_len_snapshot("wait_guard_stats_snapshot");
    WaitGuardStatsSnapshot {
        activate: WAIT_GUARD_ACTIVATE_COUNT.load(AtomicOrdering::Relaxed),
        skip: WAIT_GUARD_SKIP_COUNT.load(AtomicOrdering::Relaxed),
        drop_count: WAIT_GUARD_DROP_COUNT.load(AtomicOrdering::Relaxed),
        wait_seq: WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire),
        wait_active: WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire),
        wait_rsp: WAIT_RESUME_RSP.load(AtomicOrdering::Acquire),
        wait_rip: WAIT_RESUME_RIP.load(AtomicOrdering::Acquire),
        active_debug_id: WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire),
        conflict_count: WAIT_RESUME_CONFLICT_COUNT.load(AtomicOrdering::Relaxed),
        recovery_count: WAIT_RESUME_RECOVERY_COUNT.load(AtomicOrdering::Relaxed),
        drain_total: FORCE_COMPLETION_DRAIN_TOTAL.load(AtomicOrdering::Relaxed),
        force_pop_rearm: COMPLETION_FORCE_POP_REARM_COUNT.load(AtomicOrdering::Relaxed),
        cache_len,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct IdentifyTryFinishCounters {
    pub call: u64,
    pub cache_hit: u64,
    pub poll_match: u64,
    pub poll_miss: u64,
    pub notfound: u64,
    pub error: u64,
}

pub fn identify_try_finish_counters() -> IdentifyTryFinishCounters {
    IdentifyTryFinishCounters {
        call: IDENTIFY_TRY_FINISH_CALL_COUNT.load(AtomicOrdering::Relaxed),
        cache_hit: IDENTIFY_TRY_FINISH_CACHE_HIT_COUNT.load(AtomicOrdering::Relaxed),
        poll_match: IDENTIFY_TRY_FINISH_POLL_MATCH_COUNT.load(AtomicOrdering::Relaxed),
        poll_miss: IDENTIFY_TRY_FINISH_POLL_MISS_COUNT.load(AtomicOrdering::Relaxed),
        notfound: IDENTIFY_TRY_FINISH_NOTFOUND_COUNT.load(AtomicOrdering::Relaxed),
        error: IDENTIFY_TRY_FINISH_ERROR_COUNT.load(AtomicOrdering::Relaxed),
    }
}

pub fn submit_inflight_count() -> u64 {
    SUBMIT_INFLIGHT_COUNT.load(AtomicOrdering::Relaxed)
}

pub fn force_drain_completions(label: &str) -> (usize, usize) {
    force_drain_completions_to_cache(label)
}

#[derive(Clone, Debug)]
pub struct QueueSlotSample {
    pub index: u16,
    pub status: u32,
    pub seq: u64,
    pub user_token: u64,
}

#[derive(Clone, Debug)]
pub struct QueueStateSnapshot {
    pub head: u32,
    pub tail: u32,
    pub seq: u64,
    pub pending_count: usize,
    pub slots: Vec<QueueSlotSample>,
}

pub fn queue_state_snapshot(max_slots: u16) -> Option<QueueStateSnapshot> {
    if max_slots == 0 {
        return None;
    }
    let mut slots = Vec::new();
    let mut first: Option<(u32, u32, u64)> = None;
    let mut pending = 0usize;
    for idx in 0..max_slots {
        let mut slot = abi::storage::StorageQueueDebugSlot::default();
        match crate::storage_queue_debug_slot(idx, &mut slot) {
            Ok(()) => {
                if first.is_none() {
                    first = Some((slot.head, slot.tail, slot.seq));
                }
                if slot.slot_status != STORAGE_QUEUE_STATUS_EMPTY {
                    pending += 1;
                }
                slots.push(QueueSlotSample {
                    index: idx,
                    status: slot.slot_status,
                    seq: slot.slot_seq,
                    user_token: slot.slot_user_token,
                });
            }
            Err(err) => {
                let msg = format!(
                    "[FSDBG] queue_state_snapshot slot idx={} err={:?}",
                    idx, err
                );
                log_fs_direct_line(msg.as_bytes());
                emit_storage_log("queue_state_slot_err", |log| {
                    log.dec("idx", idx as u64);
                    log.note("error", format!("{:?}", err).as_str());
                });
                break;
            }
        }
    }
    if let Some((head, tail, seq)) = first {
        Some(QueueStateSnapshot {
            head,
            tail,
            seq,
            pending_count: pending,
            slots,
        })
    } else {
        None
    }
}

pub fn queue_state_snapshot_log(label: &str, max_slots: u16) {
    match queue_state_snapshot(max_slots) {
        Some(snapshot) => {
            let mut msg = format!(
                "[FSDBG] storage queue summary label={} head={} tail={} seq=0x{:016x} pending_sample={}",
                label, snapshot.head, snapshot.tail, snapshot.seq, snapshot.pending_count
            );
            emit_storage_log("queue_state_snapshot", |log| {
                log.note("label", label);
                log.dec("head", snapshot.head as u64);
                log.dec("tail", snapshot.tail as u64);
                log.hex("seq", snapshot.seq);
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
            for sample in snapshot.slots.iter() {
                msg.push_str(&format!(
                    " [{}:0x{:x}/0x{:016x}/0x{:016x}]",
                    sample.index, sample.status, sample.seq, sample.user_token
                ));
            }
            log_fs_line(msg.as_bytes());
        }
        None => {
            let msg = format!("[FSDBG] storage queue summary label={} unavailable", label);
            log_fs_line(msg.as_bytes());
            emit_storage_log("queue_state_snapshot", |log| {
                log.note("label", label);
                log.bool_flag("available", false);
            });
        }
    }
}

pub fn wait_guard_stats_log(label: &str) {
    log_wait_guard_stats(label);
}

pub fn wait_guard_stats_log_throttled(label: &str) {
    if should_log_throttled(
        label,
        &WAIT_GUARD_STATS_THROTTLE_COUNT,
        WAIT_GUARD_STATS_THROTTLE_LIMIT,
        |l| l.starts_with("swaptest"),
    ) {
        log_wait_guard_stats(label);
    }
}

pub fn wait_resume_slot_snapshot_log(label: &str) {
    if STORAGE_COMPLETION_SIMPLE_MODE {
        return;
    }
    log_wait_resume_slot_snapshot(label);
}

pub fn wait_resume_slot_snapshot_log_throttled(label: &str) {
    if STORAGE_COMPLETION_SIMPLE_MODE {
        return;
    }
    if should_log_throttled(
        label,
        &WAIT_RESUME_SLOT_SNAPSHOT_THROTTLE_COUNT,
        WAIT_RESUME_SLOT_SNAPSHOT_LIMIT,
        |l| l.starts_with("swaptest") || l.contains("slot_write"),
    ) {
        log_wait_resume_slot_snapshot(label);
    }
}

pub fn wait_guard_force_recover(label: &str) {
    wait_resume_force_recover(label);
}

fn wait_guard_force_trace(label: &str, seq: u64) {
    let msg = format!("[FSDBG] wait_guard force {} seq=0x{:016x}", label, seq);
    log_fs_direct_line(msg.as_bytes());
}

fn should_log_throttled(
    label: &str,
    counter: &AtomicU64,
    limit: u64,
    force_pred: impl Fn(&str) -> bool,
) -> bool {
    if force_pred(label) {
        return true;
    }
    let sample = counter.fetch_add(1, AtomicOrdering::Relaxed);
    sample < limit || (sample + 1).is_power_of_two()
}

fn log_completion_cache_snapshot_fallback(label: &str) {
    let sample = COMPLETION_CACHE_SNAPSHOT_FALLBACK_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if sample >= COMPLETION_CACHE_SNAPSHOT_FALLBACK_LOG_LIMIT && !(sample + 1).is_power_of_two() {
        return;
    }
    let wait_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let wait_active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let active_debug_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
    let msg = format!(
        "[FSDBG] completion_cache snapshot fallback label={} sample={} wait_seq=0x{:016x} wait_active={} active_debug_id={}",
        label,
        sample + 1,
        wait_seq,
        wait_active as u8,
        active_debug_id
    );
    log_fs_direct_line(msg.as_bytes());
    emit_storage_log("completion_cache_snapshot_fallback", |log| {
        log.note("label", label);
        log.dec("sample", sample + 1);
        log.wait_seq(wait_seq);
        log.bool_flag("wait_active", wait_active);
        log.guard_id(active_debug_id);
    });
}

fn completion_cache_len_snapshot(label: &str) -> usize {
    match COMPLETION_CACHE.try_lock() {
        Some(cache) => cache.len(),
        None => {
            log_completion_cache_snapshot_fallback(label);
            0
        }
    }
}

fn completion_cache_front_seq_snapshot(label: &str) -> Option<u64> {
    match COMPLETION_CACHE.try_lock() {
        Some(cache) => cache.front().map(|entry| entry.seq_no),
        None => {
            log_completion_cache_snapshot_fallback(label);
            None
        }
    }
}

fn wait_resume_force_recover(label: &str) {
    if WAIT_RESUME_RECOVERY_IN_PROGRESS
        .compare_exchange(false, true, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
        .is_err()
    {
        return;
    }
    let seq_snapshot = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let rsp_snapshot = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let rip_snapshot = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    let active_id = WAIT_GUARD_ACTIVE_DEBUG_ID.load(AtomicOrdering::Acquire);
    let conflict_count = WAIT_RESUME_CONFLICT_COUNT.load(AtomicOrdering::Relaxed);
    emit_storage_log("wait_guard_recover_start", |log| {
        log.note("label", label);
        log.seq(seq_snapshot);
        log.hex("rsp_snapshot", rsp_snapshot as u64);
        log.hex("rip_snapshot", rip_snapshot as u64);
        log.guard_id(active_id);
        log.dec("conflicts", conflict_count);
    });
    let mut msg = format!(
        "[FSDBG] wait_resume force_recover label={} seq_snapshot=0x{:016x} rsp=0x{:016x} rip=0x{:016x} active_debug_id={} conflicts={} ",
        label, seq_snapshot, rsp_snapshot, rip_snapshot, active_id, conflict_count
    );
    if let Some(slot) = wait_resume_slot_ptr() {
        let state = wait_resume_slot_state(slot);
        let request_seq = slot.request_seq.load(AtomicOrdering::Acquire);
        let applied_seq = slot.applied_seq.load(AtomicOrdering::Acquire);
        let request_entry = slot.request_entry.load(AtomicOrdering::Acquire);
        let request_stack = slot.request_stack.load(AtomicOrdering::Acquire);
        let resume_rip = slot.resume_rip.load(AtomicOrdering::Acquire);
        msg.push_str(&format!(
            "slot_state={} request_seq=0x{:016x} applied_seq=0x{:016x} request_entry=0x{:016x} request_stack=0x{:016x} resume_rip=0x{:016x}",
            state,
            request_seq,
            applied_seq,
            request_entry,
            request_stack,
            resume_rip
        ));
        slot.state
            .store(StorageWaitResumeState::Idle as u32, AtomicOrdering::Release);
    } else {
        msg.push_str("slot_state=missing");
    }
    log_fs_direct_line(msg.as_bytes());
    WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
    WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
    WAIT_RESUME_SEQ.store(0, AtomicOrdering::SeqCst);
    WAIT_RESUME_RSP.store(0, AtomicOrdering::SeqCst);
    WAIT_RESUME_RIP.store(0, AtomicOrdering::SeqCst);
    WAIT_RESUME_CONFLICT_COUNT.store(0, AtomicOrdering::Release);
    WAIT_RESUME_RECOVERY_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    emit_wait_active_log_with(
        "wait_guard_recover_reset",
        false,
        Some(seq_snapshot),
        |log| {
            log.note("label", label);
            log.hex("prev_rsp", rsp_snapshot as u64);
            log.hex("prev_rip", rip_snapshot as u64);
        },
    );
    debug_wait_resume_state("wait_resume force_recover after_reset");
    WAIT_RESUME_RECOVERY_IN_PROGRESS.store(false, AtomicOrdering::Release);
    resume_dispatch();
    let (drained, cache_len) = force_drain_completions_to_cache("force_recover");
    let drain_msg = format!(
        "[FSDBG] wait_resume force_recover drain_summary label={} drained={} cache_len={}",
        label, drained, cache_len
    );
    log_fs_direct_line(drain_msg.as_bytes());
    emit_storage_log("wait_guard_recover_drain", |log| {
        log.note("label", label);
        log.dec("drained", drained as u64);
        log.dec("cache_len", cache_len as u64);
    });
    if drained > 0 {
        rearm_completion_force_pop(label);
    }
    emit_storage_log("wait_guard_recover_end", |log| {
        log.note("label", label);
    });
}

const FS_LOG_ENABLED: bool = true;
pub(crate) const STORAGE_TRACE_ENABLED: bool = false;

#[cfg(test)]
static TEST_WAIT_RESUME_SLOT: StorageWaitResumeSlot = StorageWaitResumeSlot::new();

#[inline(always)]
fn fs_trace_should_emit(message: &[u8]) -> bool {
    if STORAGE_TRACE_ENABLED {
        return true;
    }
    // Drop ultra-chatty traces by default. Keep obvious error/timeout signals.
    if message.starts_with(b"[FSDBG] log_fs_line failure") {
        return true;
    }
    let is_errish =
        message.windows(3).any(|w| w == b"err") || message.windows(7).any(|w| w == b"timeout");
    if message.starts_with(b"[FSDBG]")
        || message.starts_with(b"[SUBMITDBG]")
        || message.starts_with(b"[IDENTDBG]")
    {
        return false;
    }
    if message.starts_with(b"[FS]")
        || message.starts_with(b"[SWDBG]")
        || message.starts_with(b"[SC]")
    {
        // Keep only obvious errors/timeouts unless explicit tracing is enabled.
        return is_errish;
    }
    if message.starts_with(b"storage ") {
        // Preserve failure signals even when tracing is disabled.
        return is_errish;
    }
    true
}

#[cfg(test)]
fn write_fs_line_host(buf: &[u8]) {
    use std::io::Write;

    let _ = std::io::stderr().write_all(buf);
}

pub fn log_fs_line(message: &[u8]) {
    if !FS_LOG_ENABLED {
        let _ = message;
        return;
    }
    if !fs_trace_should_emit(message) {
        return;
    }
    const MAX_LINE: usize = 512;
    const TRUNC_SUFFIX: &[u8] = b"...";
    let mut buf = [0u8; MAX_LINE];
    let mut idx = 0usize;
    push_bytes(&mut buf, &mut idx, LOG_PREFIX);
    // reserve newline
    let available = buf.len().saturating_sub(idx + 1);
    if available > 0 && !message.is_empty() {
        if message.len() <= available {
            buf[idx..idx + message.len()].copy_from_slice(message);
            idx += message.len();
        } else if available > TRUNC_SUFFIX.len() {
            let head_len = available - TRUNC_SUFFIX.len();
            buf[idx..idx + head_len].copy_from_slice(&message[..head_len]);
            idx += head_len;
            buf[idx..idx + TRUNC_SUFFIX.len()].copy_from_slice(TRUNC_SUFFIX);
            idx += TRUNC_SUFFIX.len();
        } else {
            buf[idx..idx + available].copy_from_slice(&message[..available]);
            idx += available;
        }
    }
    buf[idx] = b'\n';
    idx += 1;

    #[cfg(test)]
    write_fs_line_host(&buf[..idx]);
    #[cfg(not(test))]
    {
        if let Err(err) = sys_route_set(0) {
            log_fs_failure(b"route_set", Some(err), message, true);
            return;
        }
        if let Err(err) = sys_write(STDOUT_FD, buf.as_ptr(), idx) {
            log_fs_failure(b"write_line", Some(err), message, true);
        }
    }
}

#[inline]
pub fn log_failure_count() -> usize {
    LOG_FAILURE_COUNT.load(AtomicOrdering::Relaxed)
}

pub fn drain_log_failures() -> usize {
    LOG_FAILURE_COUNT.swap(0, AtomicOrdering::Relaxed)
}

pub fn log_fs_direct_line(message: &[u8]) {
    if !FS_LOG_ENABLED {
        let _ = message;
        return;
    }
    if !fs_trace_should_emit(message) {
        return;
    }
    const MAX_LINE: usize = 512;
    const TRUNC_SUFFIX: &[u8] = b"...";
    let mut buf = [0u8; MAX_LINE];
    let mut idx = 0usize;
    // reserve newline
    let available = buf.len().saturating_sub(1);
    if available > 0 && !message.is_empty() {
        if message.len() <= available {
            buf[..message.len()].copy_from_slice(message);
            idx = message.len();
        } else if available > TRUNC_SUFFIX.len() {
            let head_len = available - TRUNC_SUFFIX.len();
            buf[..head_len].copy_from_slice(&message[..head_len]);
            idx = head_len;
            buf[idx..idx + TRUNC_SUFFIX.len()].copy_from_slice(TRUNC_SUFFIX);
            idx += TRUNC_SUFFIX.len();
        } else {
            buf[..available].copy_from_slice(&message[..available]);
            idx = available;
        }
    }
    buf[idx] = b'\n';
    idx += 1;

    #[cfg(test)]
    write_fs_line_host(&buf[..idx]);
    #[cfg(not(test))]
    {
        if let Err(err) = sys_route_set(0) {
            log_fs_failure(b"route_set", Some(err), message, false);
            return;
        }
        if let Err(err) = sys_write(STDOUT_FD, buf.as_ptr(), idx) {
            log_fs_failure(b"write_line", Some(err), message, false);
        }
    }
}

pub fn log_swdbg(message: &str) {
    if log_direct(message.as_bytes()).is_err() {
        log_serial_unchecked(&[message.as_bytes()]);
    }
}

#[inline(always)]
fn should_trace_attempt_u64(attempt: u64) -> bool {
    attempt < 8 || attempt.is_power_of_two()
}

pub fn debug_wait_resume_state(label: &str) {
    let seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    let active = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let slot_snapshot = if let Some(slot) = wait_resume_slot_ptr() {
        let state = wait_resume_slot_state(slot);
        let request_seq = slot.request_seq.load(AtomicOrdering::Acquire);
        let applied_seq = slot.applied_seq.load(AtomicOrdering::Acquire);
        let request_entry = slot.request_entry.load(AtomicOrdering::Acquire);
        let request_stack = slot.request_stack.load(AtomicOrdering::Acquire);
        let resume_rip = slot.resume_rip.load(AtomicOrdering::Acquire);
        format!(
            " slot_state={} request_seq=0x{:016x} applied_seq=0x{:016x} request_entry=0x{:016x} request_stack=0x{:016x} resume_rip=0x{:016x}",
            state, request_seq, applied_seq, request_entry, request_stack, resume_rip
        )
    } else {
        String::from(" slot=uninit")
    };
    let msg = format!(
        "[FSDBG] wait_resume_state label={} active={} seq=0x{:016x} rsp=0x{:016x} rip=0x{:016x}{}",
        label, active as u8, seq, rsp, rip, slot_snapshot
    );
    log_fs_direct_line(msg.as_bytes());
}

pub fn debug_completion_cache(label: &str) {
    let (len, preview) = {
        let cache = COMPLETION_CACHE.lock();
        let len = cache.len();
        let mut preview = String::new();
        for entry in cache.iter().take(4) {
            let entry_str = format!(" seq=0x{:016x}/status=0x{:04x}", entry.seq_no, entry.status);
            preview.push_str(&entry_str);
        }
        (len, preview)
    };
    let msg = format!(
        "[FSDBG] completion_cache label={} len={} preview={}",
        label, len, preview
    );
    log_fs_direct_line(msg.as_bytes());
}

#[cfg_attr(test, allow(dead_code))]
fn log_fs_failure(stage: &[u8], err: Option<Error>, original: &[u8], add_prefix: bool) {
    const PREVIEW_LIMIT: usize = 48;
    LOG_FAILURE_COUNT.fetch_add(1, AtomicOrdering::Relaxed);

    let mut buf = [0u8; 224];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FSDBG] log_fs_line failure stage=");
    push_bytes(&mut buf, &mut idx, stage);
    if let Some(err) = err {
        push_bytes(&mut buf, &mut idx, b" err=");
        push_error(&mut buf, &mut idx, &err);
    }
    if add_prefix {
        push_bytes(&mut buf, &mut idx, b" include_prefix=true");
    }
    if !original.is_empty() {
        let preview_len = min(original.len(), PREVIEW_LIMIT);
        push_bytes(&mut buf, &mut idx, b" preview=\"");
        push_bytes(&mut buf, &mut idx, &original[..preview_len]);
        if original.len() > PREVIEW_LIMIT {
            push_bytes(&mut buf, &mut idx, b"...");
        }
        push_bytes(&mut buf, &mut idx, b"\"");
    }
    push_bytes(&mut buf, &mut idx, b"\n");

    let _ = sys_route_set(0);
    let _ = sys_write(STDOUT_FD, buf.as_ptr(), idx)
        .or_else(|_| sys_write(STDERR_FD, buf.as_ptr(), idx));
}

#[allow(unreachable_patterns)]
fn opcode_phase(opcode: StorageOpcode) -> &'static str {
    match opcode {
        StorageOpcode::Identify => "identify",
        StorageOpcode::Write => "write",
        StorageOpcode::Read => "read",
        StorageOpcode::Flush => "flush",
        _ => "unknown",
    }
}

fn wait_resume_slot_ptr() -> Option<&'static StorageWaitResumeSlot> {
    *WAIT_RESUME_SLOT.call_once(init_wait_resume_slot)
}

#[cfg(test)]
fn init_wait_resume_slot() -> Option<&'static StorageWaitResumeSlot> {
    Some(&TEST_WAIT_RESUME_SLOT)
}

#[cfg(not(test))]
fn init_wait_resume_slot() -> Option<&'static StorageWaitResumeSlot> {
    let prot = (MmapProt::READ | MmapProt::WRITE).to_raw();
    let flags = (MmapFlags::PRIVATE | MmapFlags::ANONYMOUS).to_raw();
    let page_len = WAIT_RESUME_SLOT_PAGE_LEN;
    let slot_uva = match crate::sys_mmap(0, page_len, prot, flags, -1, 0) {
        Ok(ptr) => ptr,
        Err(err) => {
            WAIT_RESUME_SLOT_FAIL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            log_fs_line(
                format!(
                    "[FSDBG] wait_resume_slot mmap err={:?} page_len=0x{:x}",
                    err, page_len
                )
                .as_bytes(),
            );
            return None;
        }
    };
    if slot_uva & (page_len - 1) != 0 {
        WAIT_RESUME_SLOT_FAIL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
        log_fs_line(
            format!(
                "[FSDBG] wait_resume_slot mmap unaligned addr=0x{:x} page_len=0x{:x}",
                slot_uva, page_len
            )
            .as_bytes(),
        );
        let _ = crate::sys_munmap(slot_uva, page_len);
        return None;
    }
    unsafe {
        ptr::write_bytes(slot_uva as *mut u8, 0, page_len);
        ptr::write(
            slot_uva as *mut StorageWaitResumeSlot,
            StorageWaitResumeSlot::new(),
        );
    }
    match crate::storage_wait_resume_share(slot_uva as *const StorageWaitResumeSlot) {
        Ok(()) => {
            let msg = format!(
                "[FSDBG] wait_resume_slot registered uva=0x{:x} len=0x{:x}",
                slot_uva, page_len
            );
            log_fs_line(msg.as_bytes());
            Some(unsafe { &*(slot_uva as *const StorageWaitResumeSlot) })
        }
        Err(err) => {
            WAIT_RESUME_SLOT_FAIL_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
            log_fs_line(
                format!(
                    "[FSDBG] wait_resume_slot share err={:?} uva=0x{:x}",
                    err, slot_uva
                )
                .as_bytes(),
            );
            None
        }
    }
}

fn wait_resume_slot_write(seq: u64, rsp: usize, rip: usize) -> bool {
    let Some(entry) = wait_resume_entry() else {
        return false;
    };
    let slot = match wait_resume_slot_ptr() {
        Some(slot) => {
            log_wait_resume_slot_state("slot_write_pre");
            let before_state = wait_resume_slot_state(slot);
            let before_msg = format!(
                "[FSDBG] wait_resume_slot write slot_ready state={} request_seq=0x{:016x} applied_seq=0x{:016x}",
                before_state,
                slot.request_seq.load(AtomicOrdering::Acquire),
                slot.applied_seq.load(AtomicOrdering::Acquire)
            );
            log_fs_direct_line(before_msg.as_bytes());
            emit_slot_log("wait_slot_write_pre", seq, rsp, rip, Some(slot));
            slot
        }
        None => {
            let msg = format!(
                "[FSDBG] wait_resume_slot write skipped (slot missing) seq=0x{:016x} rsp=0x{:016x} rip=0x{:016x}",
                seq, rsp, rip
            );
            log_fs_line(msg.as_bytes());
            emit_slot_log("wait_slot_write_missing", seq, rsp, rip, None);
            return false;
        }
    };
    let begin_msg = format!(
        "[FSDBG] wait_resume_slot write begin seq=0x{:016x} rsp=0x{:016x} rip=0x{:016x}",
        seq, rsp, rip
    );
    log_fs_direct_line(begin_msg.as_bytes());
    slot.request_entry
        .store(entry as u64, AtomicOrdering::Release);
    slot.request_stack
        .store(rsp as u64, AtomicOrdering::Release);
    slot.resume_rip.store(rip as u64, AtomicOrdering::Release);
    slot.applied_seq.store(0, AtomicOrdering::Release);
    slot.request_seq.store(seq, AtomicOrdering::Release);
    slot.state.store(
        StorageWaitResumeState::Armed as u32,
        AtomicOrdering::Release,
    );
    log_wait_resume_slot_event(b"write", seq, rsp as u64, rip as u64, slot);
    log_wait_resume_slot_snapshot("slot_write");
    let after_state = wait_resume_slot_state(slot);
    let after_msg = format!(
        "[FSDBG] wait_resume_slot write committed seq=0x{:016x} state={} req_entry=0x{:016x} req_stack=0x{:016x}",
        seq,
        after_state,
        slot.request_entry.load(AtomicOrdering::Acquire),
        slot.request_stack.load(AtomicOrdering::Acquire)
    );
    log_fs_direct_line(after_msg.as_bytes());
    log_wait_resume_slot_state("slot_write_post");
    emit_slot_log("wait_slot_write_post", seq, rsp, rip, Some(slot));
    true
}

fn wait_resume_slot_clear() {
    if let Some(slot) = wait_resume_slot_ptr() {
        log_wait_resume_slot_state("slot_clear_pre");
        emit_slot_log("wait_slot_clear_pre", 0, 0, 0, Some(slot));
        slot.request_entry.store(0, AtomicOrdering::Release);
        slot.request_stack.store(0, AtomicOrdering::Release);
        slot.request_seq.store(0, AtomicOrdering::Release);
        slot.resume_rip.store(0, AtomicOrdering::Release);
        slot.applied_seq.store(0, AtomicOrdering::Release);
        slot.state
            .store(StorageWaitResumeState::Idle as u32, AtomicOrdering::Release);
        log_wait_resume_slot_event(b"clear", 0, 0, 0, slot);
        log_wait_resume_slot_state("slot_clear_post");
        emit_slot_log("wait_slot_clear_post", 0, 0, 0, Some(slot));
    }
}

fn reset_wait_resume_state(label: &str) {
    wait_resume_slot_clear();
    let prev_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let prev_rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let prev_rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    WAIT_RESUME_SEQ.store(0, AtomicOrdering::Release);
    WAIT_RESUME_RSP.store(0, AtomicOrdering::Release);
    WAIT_RESUME_RIP.store(0, AtomicOrdering::Release);
    WAIT_RESUME_ACTIVE.store(false, AtomicOrdering::Release);
    WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
    emit_wait_active_log_with("wait_guard_reset_state", false, Some(prev_seq), |log| {
        log.note("label", label);
        log.hex("prev_rsp", prev_rsp as u64);
        log.hex("prev_rip", prev_rip as u64);
    });
    log_identify_trace(&format!("[FSDBG] wait_resume reset label={}", label));
}

fn wait_resume_slot_rearm(seq: u64) -> bool {
    let rsp = WAIT_RESUME_RSP.load(AtomicOrdering::Acquire);
    let rip = WAIT_RESUME_RIP.load(AtomicOrdering::Acquire);
    if rsp == 0 || rip == 0 {
        return false;
    }
    let result = wait_resume_slot_write(seq, rsp, rip);
    if !result {
        log_fs_line(b"[FSDBG] wait_resume slot rearm failed (no slot)");
        emit_slot_log("wait_slot_rearm_fail", seq, rsp, rip, None);
    } else if let Some(slot) = wait_resume_slot_ptr() {
        log_wait_resume_slot_event(b"rearm_success", seq, rsp as u64, rip as u64, slot);
        emit_slot_log("wait_slot_rearm_ok", seq, rsp, rip, Some(slot));
    }
    result
}

fn wait_resume_slot_state(slot: &StorageWaitResumeSlot) -> u32 {
    slot.state.load(AtomicOrdering::Acquire)
}

fn log_wait_resume_slot_state(label: &str) {
    if !STORAGE_TRACE_ENABLED {
        let _ = label;
        return;
    }
    let wait_seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    match wait_resume_slot_ptr() {
        Some(slot) => {
            let state = wait_resume_slot_state(slot);
            let request_seq = slot.request_seq.load(AtomicOrdering::Acquire);
            let applied_seq = slot.applied_seq.load(AtomicOrdering::Acquire);
            let request_entry = slot.request_entry.load(AtomicOrdering::Acquire);
            let request_stack = slot.request_stack.load(AtomicOrdering::Acquire);
            serial_println!(
                "[FSDBG] wait_resume slot state label={} state={} request_seq=0x{:016x} applied_seq=0x{:016x} wait_seq=0x{:016x} req_entry=0x{:016x} req_stack=0x{:016x}",
                label,
                state,
                request_seq,
                applied_seq,
                wait_seq,
                request_entry,
                request_stack
            );
        }
        None => {
            serial_println!(
                "[FSDBG] wait_resume slot state label={} slot_missing wait_seq=0x{:016x}",
                label,
                wait_seq
            );
        }
    }
}

fn is_canonical(addr: usize) -> bool {
    const CANONICAL_MASK: u64 = 0xFFFF_0000_0000_0000;
    const CANONICAL_POSITIVE: u64 = 0;
    const CANONICAL_NEGATIVE: u64 = CANONICAL_MASK;
    let sign = (addr as u64) & CANONICAL_MASK;
    sign == CANONICAL_POSITIVE || sign == CANONICAL_NEGATIVE
}

fn code_bounds_hint() -> (usize, usize) {
    let samples: [usize; 5] = [
        StorageWaitGuard::new as *const () as usize,
        StorageWaitGuard::arm_before_submit as *const () as usize,
        StorageWaitGuard::finalize_after_submit as *const () as usize,
        submit_with_guard as *const () as usize,
        identify_start as *const () as usize,
    ];
    let mut min = usize::MAX;
    let mut max = 0usize;
    for &addr in &samples {
        if addr < min {
            min = addr;
        }
        if addr > max {
            max = addr;
        }
    }
    // widen by one huge page to accommodate nearby inlined code
    let margin: usize = 0x20000;
    let lo = min.saturating_sub(margin);
    let hi = max.saturating_add(margin);
    (lo, hi)
}

fn log_wait_resume_slot_event(
    label: &[u8],
    seq: u64,
    rsp: u64,
    rip: u64,
    slot: &StorageWaitResumeSlot,
) {
    let mut buf = [0u8; 192];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FSDBG] wait_resume_slot ");
    push_bytes(&mut buf, &mut idx, label);
    push_bytes(&mut buf, &mut idx, b" seq=0x");
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" req_entry=0x");
    push_hex(
        &mut buf,
        &mut idx,
        slot.request_entry.load(AtomicOrdering::Acquire),
    );
    push_bytes(&mut buf, &mut idx, b" req_stack=0x");
    push_hex(
        &mut buf,
        &mut idx,
        slot.request_stack.load(AtomicOrdering::Acquire),
    );
    push_bytes(&mut buf, &mut idx, b" rsp=0x");
    push_hex(&mut buf, &mut idx, rsp);
    push_bytes(&mut buf, &mut idx, b" rip=0x");
    push_hex(&mut buf, &mut idx, rip);
    push_bytes(&mut buf, &mut idx, b" state=");
    push_dec(&mut buf, &mut idx, wait_resume_slot_state(slot) as usize);
    push_bytes(&mut buf, &mut idx, b" applied=0x");
    push_hex(
        &mut buf,
        &mut idx,
        slot.applied_seq.load(AtomicOrdering::Acquire),
    );
    log_fs_line(&buf[..idx]);
}

fn log_wait_resume_slot_snapshot(label: &str) {
    if let Some(slot) = wait_resume_slot_ptr() {
        let state = wait_resume_slot_state(slot);
        let msg = format!(
            "[FSDBG] wait_resume_slot snapshot label={} state={} request_seq=0x{:016x} applied_seq=0x{:016x} req_entry=0x{:016x} req_stack=0x{:016x} resume_rip=0x{:016x}",
            label,
            state,
            slot.request_seq.load(AtomicOrdering::Acquire),
            slot.applied_seq.load(AtomicOrdering::Acquire),
            slot.request_entry.load(AtomicOrdering::Acquire),
            slot.request_stack.load(AtomicOrdering::Acquire),
            slot.resume_rip.load(AtomicOrdering::Acquire)
        );
        log_fs_direct_line(msg.as_bytes());
    } else {
        let msg = format!(
            "[FSDBG] wait_resume_slot snapshot label={} slot=uninit",
            label
        );
        log_fs_direct_line(msg.as_bytes());
    }
}

pub fn log_direct(message: &[u8]) -> Result<()> {
    if !fs_trace_should_emit(message) {
        return Ok(());
    }
    sys_route_set(0)?;
    sys_write(STDOUT_FD, message.as_ptr(), message.len()).map(|_| ())
}

fn cooperative_wait_for_storage(storage_pid: u32, attempt: usize) {
    // Strictly for blocking queue/completion waits. Do not call this from
    // submit-only paths; async submit may only issue scheduler ready hints.
    if storage_pid != 0 && attempt.is_multiple_of(4) {
        let _ = sys_sched_set_next(0, storage_pid);
    }
    if storage_pid != 0 && attempt.is_multiple_of(16) {
        let _ = sys_exo_sched_handoff(storage_pid, DEFAULT_STORAGE_HANDOFF_QUANTUM_TICKS);
    }
    let wait_hint = WaitSet::IPC_STOR | WaitSet::TIMER0;
    if attempt.is_multiple_of(128) {
        // SYS_EXO_WAIT は軽量プリミティブ（pid/nohang は現状無視）なので、
        // ここでは「カーネル境界を踏む」目的で呼ぶ。
        crate::wait::wait_nohang(wait_hint);
    } else if attempt.is_multiple_of(16) {
        crate::wait::wait_for(storage_pid, true, wait_hint);
    } else {
        // busy spin を避け、必ず kernel boundary を踏む。
        crate::wait::wait_nohang(wait_hint);
    }
}

fn log_queue_ready_retry(attempt: usize) {
    let mut buf = [0u8; 112];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"storage queue wait attempt=");
    push_dec(&mut buf, &mut idx, attempt + 1);
    log_fs_line(&buf[..idx]);
}

fn log_queue_ready_success(info: &StorageQueueDmaInfo) {
    let mut buf = [0u8; 160];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FS] storage queue ready base_pfn=0x");
    push_hex(&mut buf, &mut idx, info.base_pfn as u64);
    push_bytes(&mut buf, &mut idx, b" pages=");
    push_dec(&mut buf, &mut idx, info.page_count as usize);
    push_bytes(&mut buf, &mut idx, b" kva=0x");
    push_hex(&mut buf, &mut idx, info.kernel_vaddr);
    log_fs_direct_line(&buf[..idx]);
}

fn log_queue_ready_timeout() {
    log_fs_line(b"[FS] storage queue ready wait timeout");
    log_fs_direct_line(b"[FSDBG] storage queue ready wait timeout");
}

pub fn resume_dispatch() {
    static RESUME_DISPATCH_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    let armed = WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire);
    let seq = WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire);
    let log_sample = RESUME_DISPATCH_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    if log_sample < 256 {
        let msg = format!(
            "[FSDBG] resume_dispatch enter armed={} seq=0x{:016x}",
            armed as u8, seq
        );
        log_fs_direct_line(msg.as_bytes());
    }
    let cache_len_before = {
        let cache = COMPLETION_CACHE.lock();
        cache.len()
    };
    let has_cached_target = if seq != 0 {
        let cache = COMPLETION_CACHE.lock();
        let found = cache.iter().any(|entry| entry.seq_no == seq);
        drop(cache);
        found
    } else {
        false
    };
    emit_storage_log("resume_dispatch_enter", |log| {
        log.bool_flag("wait_active", armed);
        log.seq(seq);
        log.dec("cache_before", cache_len_before as u64);
        log.bool_flag("has_cached_target", has_cached_target);
        log.dec("log_sample", log_sample as u64);
    });

    let mut drained = 0usize;
    let mut last_seq = 0u64;
    let mut last_status = 0u16;

    if !has_cached_target {
        for _ in 0..64 {
            match poll_completion_kernel_only("resume_dispatch") {
                Ok(entry) => {
                    last_seq = entry.seq_no;
                    last_status = entry.status;
                    completion_cache_push(entry, "resume_dispatch_poll");
                    drained += 1;
                    if seq != 0 {
                        break;
                    }
                }
                Err(Error::NotFound) => break,
                Err(err) => {
                    let mut buf = [0u8; 160];
                    let mut idx = 0;
                    push_bytes(&mut buf, &mut idx, b"[SC][resume] dispatch poll err seq=0x");
                    push_hex(&mut buf, &mut idx, seq);
                    push_bytes(&mut buf, &mut idx, b" err=");
                    push_error(&mut buf, &mut idx, &err);
                    log_fs_direct_line(&buf[..idx]);
                    break;
                }
            }
        }
    }

    let cache_len_after = {
        let cache = COMPLETION_CACHE.lock();
        cache.len()
    };
    let cache_front = completion_cache_peek_seq();
    emit_storage_log("resume_dispatch_exit", |log| {
        log.bool_flag(
            "wait_active",
            WAIT_RESUME_ACTIVE.load(AtomicOrdering::Acquire),
        );
        log.seq(seq);
        log.dec("drained", drained as u64);
        log.dec("cache_before", cache_len_before as u64);
        log.dec("cache_after", cache_len_after as u64);
        log.bool_flag("has_cached_target", has_cached_target);
        if drained > 0 {
            log.hex("last_seq", last_seq);
            log.hex("last_status", last_status as u64);
        }
        if let Some(front) = cache_front {
            log.hex("cache_front_seq", front);
        }
    });
    let mut buf = [0u8; 192];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[SC][resume] dispatch armed=");
    push_dec(&mut buf, &mut idx, armed as usize);
    push_bytes(&mut buf, &mut idx, b" seq=0x");
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" cached_target=");
    push_dec(&mut buf, &mut idx, has_cached_target as usize);
    push_bytes(&mut buf, &mut idx, b" drained=");
    push_dec(&mut buf, &mut idx, drained);
    push_bytes(&mut buf, &mut idx, b" cache_before=");
    push_dec(&mut buf, &mut idx, cache_len_before);
    push_bytes(&mut buf, &mut idx, b" cache_after=");
    push_dec(&mut buf, &mut idx, cache_len_after);
    if drained > 0 {
        push_bytes(&mut buf, &mut idx, b" last_seq=0x");
        push_hex(&mut buf, &mut idx, last_seq);
        push_bytes(&mut buf, &mut idx, b" last_status=0x");
        push_hex(&mut buf, &mut idx, last_status as u64);
    }
    log_fs_direct_line(&buf[..idx]);
    if log_sample < 256 {
        let msg = format!(
            "[FSDBG] resume_dispatch exit drained={} cache_after={}",
            drained, cache_len_after
        );
        log_fs_direct_line(msg.as_bytes());
        if let Some(front_seq) = cache_front {
            let peek_msg = format!(
                "[FSDBG] resume_dispatch cache peek seq=0x{:016x}",
                front_seq
            );
            log_fs_direct_line(peek_msg.as_bytes());
        } else {
            log_fs_direct_line(b"[FSDBG] resume_dispatch cache peek empty");
        }
    }
}

pub fn completion_cache_peek_seq() -> Option<u64> {
    completion_cache_front_seq_snapshot("completion_cache_peek_seq")
}

/// Clear all cached storage completions.
///
/// 既知の完了（特に Identify seq=1）を再解釈してしまう再起動ループを防ぐため、
/// ブートストラップ完了後や異常復旧後に呼び出してキャッシュを空にする。
pub fn completion_cache_clear(label: &'static str) -> usize {
    let cleared = {
        let mut cache = COMPLETION_CACHE.lock();
        let len = cache.len();
        cache.clear();
        len
    };
    emit_storage_log("completion_cache_clear", |log| {
        log.note("label", label);
        log.dec("cleared", cleared as u64);
    });
    if cleared > 0 {
        let msg = format!(
            "[FSDBG] completion cache cleared label={} cleared={}",
            label, cleared
        );
        log_fs_direct_line(msg.as_bytes());
    }
    cleared
}

pub fn ensure_queue_ready() -> Result<()> {
    if STORAGE_QUEUE_READY_CONFIRMED.load(AtomicOrdering::Acquire) {
        return Ok(());
    }

    let storage_pid = storage_pid_cached();
    let mut info = StorageQueueDmaInfo::default();
    for attempt in 0..QUEUE_READY_WAIT_LIMIT {
        match crate::storage_queue_dma_info(&mut info) {
            Ok(()) if info.page_count != 0 => {
                STORAGE_QUEUE_READY_CONFIRMED.store(true, AtomicOrdering::Release);
                log_queue_ready_success(&info);
                return Ok(());
            }
            Ok(()) => {}
            Err(Error::NotFound) | Err(Error::WouldBlock) => {}
            Err(err) => {
                let mut buf = [0u8; 128];
                let mut idx = 0;
                push_bytes(&mut buf, &mut idx, b"[FSDBG] storage queue ready err=");
                push_error(&mut buf, &mut idx, &err);
                log_fs_line(&buf[..idx]);
                return Err(err);
            }
        }

        if attempt % QUEUE_READY_LOG_INTERVAL == 0 {
            log_queue_ready_retry(attempt);
        }
        cooperative_wait_for_storage(storage_pid, attempt);
    }

    log_queue_ready_timeout();
    Err(Error::NotFound)
}

pub fn push_bytes(buf: &mut [u8], idx: &mut usize, bytes: &[u8]) {
    if *idx >= buf.len() {
        return;
    }
    let remaining = buf.len() - *idx;
    let copy_len = min(remaining, bytes.len());
    if copy_len == 0 {
        return;
    }
    buf[*idx..*idx + copy_len].copy_from_slice(&bytes[..copy_len]);
    *idx += copy_len;
}

pub fn push_hex(buf: &mut [u8], idx: &mut usize, mut value: u64) {
    if *idx >= buf.len() {
        return;
    }
    let mut tmp = [0u8; 16];
    let mut digits = 0;
    while value != 0 {
        let nib = (value & 0xF) as u8;
        tmp[digits] = if nib < 10 {
            b'0' + nib
        } else {
            b'a' + (nib - 10)
        };
        value >>= 4;
        digits += 1;
    }
    if digits == 0 {
        tmp[0] = b'0';
        digits = 1;
    }
    let copy_len = min(buf.len() - *idx, digits);
    for i in 0..copy_len {
        buf[*idx + i] = tmp[digits - 1 - i];
    }
    *idx += copy_len;
}

fn push_dec(buf: &mut [u8], idx: &mut usize, mut value: usize) {
    if *idx >= buf.len() {
        return;
    }
    let mut tmp = [0u8; 20];
    let mut digits = 0;
    if value == 0 {
        tmp[0] = b'0';
        digits = 1;
    } else {
        while value > 0 {
            let digit = (value % 10) as u8;
            tmp[digits] = b'0' + digit;
            value /= 10;
            digits += 1;
        }
    }
    let copy_len = min(buf.len() - *idx, digits);
    for i in 0..copy_len {
        buf[*idx + i] = tmp[digits - 1 - i];
    }
    *idx += copy_len;
}

pub fn push_error(buf: &mut [u8], idx: &mut usize, err: &Error) {
    let label = match err {
        Error::InvalidArgument => b"InvalidArgument".as_ref(),
        Error::PermissionDenied => b"PermissionDenied".as_ref(),
        Error::NotFound => b"NotFound".as_ref(),
        Error::WouldBlock => b"WouldBlock".as_ref(),
        Error::IOError => b"IOError".as_ref(),
    };
    push_bytes(buf, idx, label);
}

fn log_namespace_grant_start(ns: NamespaceId, mask: u32) {
    let mut buf = [0u8; 96];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"storage namespace_grant call ns=0x");
    push_hex(&mut buf, &mut idx, ns.raw() as u64);
    push_bytes(&mut buf, &mut idx, b" mask=0x");
    push_hex(&mut buf, &mut idx, mask as u64);
    log_fs_line(&buf[..idx]);
}

fn log_namespace_grant_result(ns: NamespaceId, mask: u32, result: &Result<()>) {
    let mut buf = [0u8; 128];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"storage namespace_grant done ns=0x");
    push_hex(&mut buf, &mut idx, ns.raw() as u64);
    push_bytes(&mut buf, &mut idx, b" mask=0x");
    push_hex(&mut buf, &mut idx, mask as u64);
    match result {
        Ok(()) => push_bytes(&mut buf, &mut idx, b" -> ok"),
        Err(err) => {
            push_bytes(&mut buf, &mut idx, b" -> err=");
            push_error(&mut buf, &mut idx, err);
        }
    }
    log_fs_line(&buf[..idx]);
}

fn log_identify_start(ns: NamespaceId, token: u64) {
    let mut buf = [0u8; 112];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"storage identify call ns=0x");
    push_hex(&mut buf, &mut idx, ns.raw() as u64);
    push_bytes(&mut buf, &mut idx, b" token=0x");
    push_hex(&mut buf, &mut idx, token);
    log_fs_line(&buf[..idx]);
}

fn log_identify_result(ns: NamespaceId, token: u64, result: &Result<u64>) {
    let mut buf = [0u8; 128];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"[FS] storage identify done ns=0x");
    push_hex(&mut buf, &mut idx, ns.raw() as u64);
    push_bytes(&mut buf, &mut idx, b" token=0x");
    push_hex(&mut buf, &mut idx, token);
    match result {
        Ok(seq) => {
            push_bytes(&mut buf, &mut idx, b" -> seq=0x");
            push_hex(&mut buf, &mut idx, *seq);
        }
        Err(err) => {
            push_bytes(&mut buf, &mut idx, b" -> err=");
            push_error(&mut buf, &mut idx, err);
        }
    }
    log_serial_unchecked(&[&buf[..idx]]);
}

pub(crate) fn log_serial_unchecked(chunks: &[&[u8]]) {
    let _ = crate::unified_log::emit_serial_line_chunks(chunks);
}

fn log_identify_trace(message: &str) {
    if IDENTIFY_TRACE_ENABLED {
        log_serial_unchecked(&[message.as_bytes()]);
    }
}

fn log_identify_trace_bytes(bytes: &[u8]) {
    if IDENTIFY_TRACE_ENABLED {
        log_serial_unchecked(&[bytes]);
    }
}

fn log_identify_direct(
    attempt: u64,
    namespace: NamespaceId,
    token: u64,
    label: &str,
    detail: &str,
) {
    if IDENTIFY_START_DIRECT_TRACE && attempt < IDENTIFY_START_DIRECT_LOG_LIMIT {
        let msg = format!(
            "[IDENTDBG] identify_start {} attempt={} ns=0x{:08x} token=0x{:016x} {}",
            label,
            attempt + 1,
            namespace.raw(),
            token,
            detail
        );
        log_fs_direct_line(msg.as_bytes());
    }
}

fn log_submit_inflight(opcode: StorageOpcode, label: &str, inflight: u64, extra: &str) {
    if SUBMIT_INFLIGHT_TRACE && inflight <= SUBMIT_INFLIGHT_LOG_LIMIT {
        let msg = format!(
            "[SUBMITDBG] inflight {} opcode={:?} count={} {}",
            label, opcode, inflight, extra
        );
        log_fs_direct_line(msg.as_bytes());
    }
}

fn log_wait_start(seq: u64) {
    let mut buf = [0u8; 80];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion begin seq=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    log_fs_line(&buf[..idx]);
}

fn record_wait_resume(seq: u64, stack: usize) {
    LAST_WAIT_RESUME_SEQ.store(seq, AtomicOrdering::Release);
    LAST_WAIT_RESUME_SP.store(stack, AtomicOrdering::Release);
}

pub fn last_wait_resume_stack() -> usize {
    LAST_WAIT_RESUME_SP.load(AtomicOrdering::Acquire)
}

pub fn last_wait_resume_seq() -> u64 {
    LAST_WAIT_RESUME_SEQ.load(AtomicOrdering::Acquire)
}

pub fn note_exo_set_resume_with_context(
    entry: usize,
    stack: usize,
    _version: usize,
    _file: &'static str,
    _line: u32,
    context: ResumeContext,
) {
    CURRENT_RESUME_ENTRY.store(entry, AtomicOrdering::Release);
    CURRENT_RESUME_STACK.store(stack, AtomicOrdering::Release);
    *CURRENT_RESUME_CONTEXT.lock() = Some(context);

    let mut buf = [0u8; 176];
    let mut idx = 0;
    let label = context.label().as_bytes();
    push_bytes(&mut buf, &mut idx, b"storage resume_set ctx=");
    push_bytes(&mut buf, &mut idx, label);
    push_bytes(&mut buf, &mut idx, b" entry=0x");
    push_hex(&mut buf, &mut idx, entry as u64);
    push_bytes(&mut buf, &mut idx, b" stack=0x");
    push_hex(&mut buf, &mut idx, stack as u64);
    push_bytes(&mut buf, &mut idx, b"\n");
    log_fs_line(&buf[..idx]);
}

pub fn storage_pid_cached() -> u32 {
    let cached = STORAGE_PID_CACHE.load(AtomicOrdering::Acquire);
    if cached != 0 {
        return cached;
    }
    if let Ok(pid) = storage_get_pid() {
        if pid != 0 {
            STORAGE_PID_CACHE.store(pid, AtomicOrdering::Release);
            STORAGE_PID_CONFIRMED.store(true, AtomicOrdering::Release);
            return pid;
        }
    }
    // Fallback: proc_stats に予約 PID が見える場合はそれを使う。
    const STORAGEOS_RESERVED_PID: u32 = 3;
    {
        let mut header = abi::proc::ProcStatsSnapshotV1::default();
        let mut entries = [abi::proc::ProcStatEntryV1::default(); 16];
        if let Ok(count) = libos_common::query_proc_stats(&mut header, &mut entries) {
            if entries
                .iter()
                .take(count)
                .any(|entry| entry.pid == STORAGEOS_RESERVED_PID)
            {
                STORAGE_PID_CACHE.store(STORAGEOS_RESERVED_PID, AtomicOrdering::Release);
                STORAGE_PID_CONFIRMED.store(true, AtomicOrdering::Release);
                return STORAGEOS_RESERVED_PID;
            }
        }
    }
    if !STORAGE_PID_FALLBACK_LOGGED.swap(true, AtomicOrdering::Relaxed) {
        log_fs_direct_line(b"[FSDBG] storage_pid_cached missing; cache left empty");
    }
    0
}

/// 現在のカーネル登録に基づいて StorageOS PID を確認する。
///
/// - StorageOS が未登録/終了済みなら `0` を返す（stale な予約PIDを返さない）。
/// - Syscall が失敗した場合のみキャッシュへフォールバックする。
pub fn storage_pid_live() -> u32 {
    match storage_get_pid() {
        Ok(pid) if pid != 0 => {
            STORAGE_PID_CACHE.store(pid, AtomicOrdering::Release);
            STORAGE_PID_CONFIRMED.store(true, AtomicOrdering::Release);
            pid
        }
        Ok(_) => {
            if storage_pid_cache_confirmed() {
                STORAGE_PID_CACHE.load(AtomicOrdering::Acquire)
            } else {
                0
            }
        }
        Err(_) => STORAGE_PID_CACHE.load(AtomicOrdering::Acquire),
    }
}

pub fn update_storage_pid_cache(pid: u32) {
    if pid != 0 {
        STORAGE_PID_CACHE.store(pid, AtomicOrdering::Release);
        STORAGE_PID_CONFIRMED.store(true, AtomicOrdering::Release);
    }
}

pub fn preseed_storage_pid_cache(pid: u32) {
    if pid != 0 {
        STORAGE_PID_CACHE.store(pid, AtomicOrdering::Release);
        STORAGE_PID_CONFIRMED.store(false, AtomicOrdering::Release);
    }
}

pub fn storage_pid_cache_confirmed() -> bool {
    STORAGE_PID_CONFIRMED.load(AtomicOrdering::Acquire)
}

pub fn clear_storage_pid_cache() {
    STORAGE_PID_CACHE.store(0, AtomicOrdering::Release);
    STORAGE_PID_FALLBACK_LOGGED.store(false, AtomicOrdering::Release);
    STORAGE_PID_CONFIRMED.store(false, AtomicOrdering::Release);
}

pub fn current_resume_entry() -> usize {
    CURRENT_RESUME_ENTRY.load(AtomicOrdering::Acquire)
}

pub fn current_resume_stack() -> usize {
    CURRENT_RESUME_STACK.load(AtomicOrdering::Acquire)
}

pub fn current_resume_context() -> ResumeContext {
    CURRENT_RESUME_CONTEXT
        .lock()
        .unwrap_or(ResumeContext::Other("unset"))
}

fn log_wait_retry(seq: u64, attempt: usize) {
    let mut buf = [0u8; 96];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion retry seq=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" attempt=");
    push_dec(&mut buf, &mut idx, attempt);
    log_fs_line(&buf[..idx]);
}

fn log_wait_poll_ok(seq: u64, attempt: usize, entry: &StorageCompletion, matched: bool) {
    let mut buf = [0u8; 160];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion poll ok seq=0x",
    );
    push_hex(&mut buf, &mut idx, entry.seq_no);
    push_bytes(&mut buf, &mut idx, b" status=0x");
    push_hex(&mut buf, &mut idx, entry.status as u64);
    push_bytes(&mut buf, &mut idx, b" user=0x");
    push_hex(&mut buf, &mut idx, entry.user_token);
    push_bytes(&mut buf, &mut idx, b" attempt=");
    push_dec(&mut buf, &mut idx, attempt);
    push_bytes(&mut buf, &mut idx, b" target=0x");
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" matched=");
    push_bytes(&mut buf, &mut idx, if matched { b"true" } else { b"false" });
    log_fs_line(&buf[..idx]);
}

fn log_wait_poll_miss(seq: u64, attempt: usize, cache_depth: usize) {
    let mut buf = [0u8; 128];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion poll miss target=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" attempt=");
    push_dec(&mut buf, &mut idx, attempt);
    push_bytes(&mut buf, &mut idx, b" cache_depth=");
    push_dec(&mut buf, &mut idx, cache_depth);
    log_fs_line(&buf[..idx]);
}

fn log_wait_poll_error(seq: u64, attempt: usize, err: &Error) {
    let mut buf = [0u8; 144];
    let mut idx = 0;
    push_bytes(
        &mut buf,
        &mut idx,
        b"storage wait_for_completion poll err target=0x",
    );
    push_hex(&mut buf, &mut idx, seq);
    push_bytes(&mut buf, &mut idx, b" attempt=");
    push_dec(&mut buf, &mut idx, attempt);
    push_bytes(&mut buf, &mut idx, b" err=");
    push_error(&mut buf, &mut idx, err);
    log_fs_line(&buf[..idx]);
}

#[cfg(not(test))]
fn hint_storage_pid(pid: u32) {
    const MAX_HINT_CORES: usize = 2;
    for core in 0..MAX_HINT_CORES {
        let _ = sys_sched_set_next(core, pid);
    }
}

#[cfg(test)]
fn hint_storage_pid(_pid: u32) {}

fn poll_completion_multi(seq: u64, max_iters: usize) -> Option<Result<StorageCompletion>> {
    for _ in 0..max_iters {
        match poll_completion() {
            Ok(entry) => {
                if entry.seq_no == seq || seq == 0 {
                    log_wait_success(entry);
                    return Some(Ok(entry));
                }
                completion_cache_push(entry, "poll_multi");
            }
            Err(Error::NotFound) => continue,
            Err(err) => return Some(Err(err)),
        }
    }
    None
}

fn log_swap_entry(entry: &SwapLedgerEntry) {
    let mut buf = [0u8; 128];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"swap register token=");
    push_hex(&mut buf, &mut idx, entry.token);
    push_bytes(&mut buf, &mut idx, b" pfn=0x");
    push_hex(&mut buf, &mut idx, entry.pfn as u64);
    push_bytes(&mut buf, &mut idx, b" dirty=");
    push_bytes(
        &mut buf,
        &mut idx,
        if entry.dirty { b"true" } else { b"false" },
    );
    push_bytes(&mut buf, &mut idx, b" offset=0x");
    push_hex(&mut buf, &mut idx, entry.offset);
    log_fs_line(&buf[..idx]);
}

pub fn reserve_swap_token() -> u64 {
    SWAP_SEQUENCE.fetch_add(1, AtomicOrdering::Relaxed)
}

pub fn record_swap_entry(token: u64, pfn: u32, dirty: bool, offset: u64) {
    let entry = SwapLedgerEntry {
        token,
        pfn,
        dirty,
        offset,
    };
    let mut ledger = SWAP_LEDGER.lock();
    if ledger.len() >= SWAP_LEDGER_MAX {
        ledger.pop_front();
    }
    ledger.push_back(entry);
    drop(ledger);
    log_swap_entry(&entry);
}

pub fn clear_swap_ledger(reason: &'static str) {
    let mut ledger = SWAP_LEDGER.lock();
    let prev_len = ledger.len();
    ledger.clear();
    drop(ledger);
    log_fs_line(
        format!(
            "[FSDBG] swap ledger cleared reason={} prev_len={}",
            reason, prev_len
        )
        .as_bytes(),
    );
}

fn log_wait_success(entry: StorageCompletion) {
    let mut buf = [0u8; 144];
    let mut idx = 0;
    push_bytes(&mut buf, &mut idx, b"storage wait_for_completion ok seq=0x");
    push_hex(&mut buf, &mut idx, entry.seq_no);
    push_bytes(&mut buf, &mut idx, b" user=0x");
    push_hex(&mut buf, &mut idx, entry.user_token);
    push_bytes(&mut buf, &mut idx, b" status=0x");
    push_hex(&mut buf, &mut idx, entry.status as u64);
    log_fs_line(&buf[..idx]);

    if WAIT_RESUME_ACTIVE
        .compare_exchange(true, false, AtomicOrdering::AcqRel, AtomicOrdering::Acquire)
        .is_ok()
    {
        let release_idx = WAIT_GUARD_RELEASE_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        let prev_seq = WAIT_RESUME_SEQ.swap(0, AtomicOrdering::AcqRel);
        let rsp_snapshot = WAIT_RESUME_RSP.swap(0, AtomicOrdering::AcqRel);
        let rip_snapshot = WAIT_RESUME_RIP.swap(0, AtomicOrdering::AcqRel);
        WAIT_GUARD_ACTIVE_DEBUG_ID.store(0, AtomicOrdering::Release);
        WAIT_RESUME_CONFLICT_COUNT.store(0, AtomicOrdering::Release);
        emit_wait_active_log_with("wait_guard_release_success", false, Some(prev_seq), |log| {
            log.dec("release_idx", release_idx as u64);
            log.hex("entry_seq", entry.seq_no);
            log.status(entry.status as u32);
            log.hex("prev_rsp", rsp_snapshot as u64);
            log.hex("prev_rip", rip_snapshot as u64);
        });
        let release_log_allowed =
            release_idx <= WAIT_GUARD_RELEASE_LOG_LIMIT || release_idx.is_power_of_two();
        if release_log_allowed {
            let msg = format!(
                "[FSDBG] wait_guard release_on_success idx={} prev_seq=0x{:016x} entry_seq=0x{:016x}",
                release_idx, prev_seq, entry.seq_no
            );
            log_fs_direct_line(msg.as_bytes());
        }
        if let Some(slot) = wait_resume_slot_ptr() {
            let req_entry_snapshot = slot.request_entry.load(AtomicOrdering::Acquire);
            let req_stack_snapshot = slot.request_stack.load(AtomicOrdering::Acquire);
            let resume_rip_snapshot = slot.resume_rip.load(AtomicOrdering::Acquire);
            let request_seq_snapshot = slot.request_seq.load(AtomicOrdering::Acquire);
            let applied_snapshot = slot.applied_seq.load(AtomicOrdering::Acquire);
            slot.applied_seq.store(0, AtomicOrdering::Release);
            slot.request_seq.store(0, AtomicOrdering::Release);
            slot.request_entry.store(0, AtomicOrdering::Release);
            slot.request_stack.store(0, AtomicOrdering::Release);
            slot.resume_rip.store(0, AtomicOrdering::Release);
            slot.state
                .store(StorageWaitResumeState::Idle as u32, AtomicOrdering::Release);
            if release_log_allowed {
                log_wait_resume_slot_event(
                    b"release_on_success",
                    entry.seq_no,
                    rsp_snapshot as u64,
                    rip_snapshot as u64,
                    slot,
                );
                let msg = format!(
                    "[FSDBG] wait_guard release slot snapshots request_seq=0x{:016x} applied_seq=0x{:016x} req_entry=0x{:016x} req_stack=0x{:016x} resume_rip=0x{:016x}",
                    request_seq_snapshot,
                    applied_snapshot,
                    req_entry_snapshot,
                    req_stack_snapshot,
                    resume_rip_snapshot
                );
                log_fs_direct_line(msg.as_bytes());
            }
            log_wait_resume_slot_snapshot("release_on_success");
        }
    }
}
