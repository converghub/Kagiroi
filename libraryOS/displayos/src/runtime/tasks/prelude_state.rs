#[global_allocator]
pub(crate) static GLOBAL_ALLOCATOR: heap::SysHeapAllocator = heap::SysHeapAllocator::new();

pub(crate) use crate::drivers::keyboard::KeyEvent;
pub(crate) use crate::drivers::virtio;
pub(crate) use crate::drivers::{framebuffer, keyboard, mouse};
pub(crate) use crate::fmt_utils::{write_dec_u32, write_hex_u32, write_hex_u64};
pub(crate) use crate::fs_shell::{
    logfs_trace, run_fs_acl_demo, shell_fs_cat, shell_fs_clear, shell_fs_write,
};
pub(crate) use crate::host::display_state::HIST_MAX;
#[cfg(feature = "task-permit-runner")]
pub(crate) use crate::permit_driver::BasicDriver;
pub(crate) use crate::runtime::progress;
pub(crate) use crate::shell::hist_find_rev;
pub(crate) use crate::shell::{LINE_STATE, LineState, ensure_line_capacity, ensure_line_storage};
pub(crate) use crate::shell_utils::{
    draw_reverse_isearch_status, join_tokens, parse_route_value, token_parse_u32,
    token_parse_usize, token_to_string, token_to_u32,
};
pub(crate) use crate::ui::runtime as ui_runtime;
pub(crate) use crate::ui::runtime::RenderRequest;
pub(crate) use crate::ui::task::{InputPollTask, RenderTask};
pub(crate) use alloc::string::String;
pub(crate) use alloc::vec::Vec;
pub(crate) use core::fmt::Write;
pub(crate) use core::num::NonZeroU64;
pub(crate) use core::str;
pub(crate) use core::sync::atomic::Ordering;
pub(crate) use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};
pub(crate) use libos_common::diagnostics;
#[cfg(not(target_arch = "aarch64"))]
use libos_common::{MmapFlags, MmapProt};

// IRQ復帰時に resume トランポリンを挟むかどうか。true なら set_resume を登録し、親CR3をイベント配送に伝える。
pub(crate) const USE_RESUME_TRAMPOLINE: bool = false;
// 軽量 resume_quick を使うかどうか。false にすると resume_point を保持したままにし、再入ループを抑制する。
pub(crate) const USE_RESUME_QUICK: bool = false;

const IMPORT_QUEUE_PATH: &str = "orch/import.queue";
const IMPORT_QUEUE_POLL_MS: u64 = 500;
const IMPORT_QUEUE_WAYLAND_HINT_PREFIX: &str = "ops.wayland.expected_app_id";
const IMPORT_QUEUE_WAYLAND_HINT_PATH: &str = "orch/wayland.expected_app_id";
static IMPORT_QUEUE_LAST_MS: AtomicU64 = AtomicU64::new(0);
static IMPORT_QUEUE_SEQ: AtomicU64 = AtomicU64::new(1);
static WAYLAND_EXPECTED_APP_ID_HINT_LAST_SEQ: AtomicU64 = AtomicU64::new(0);
static IMPORT_QUEUE_HOTPATH_SKIP_COUNT: AtomicU32 = AtomicU32::new(0);
static STORAGE_RT_FACADE_READY: AtomicBool = AtomicBool::new(false);

fn import_queue_hotpath_enabled() -> bool {
    // The import queue lives in DisplayOS ramfs, not the mounted global logfs.
    // Keeping it disabled after mount strands route/import commands and makes
    // same-run app launch depend on the exact mount timing.
    true
}

fn log_import_queue_hotpath_skip(reason: &'static str) {
    let count = IMPORT_QUEUE_HOTPATH_SKIP_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if count <= 4 || count.is_power_of_two() {
        crate::serial_println!(
            "[SHELL][IMPORT] hotpath skip reason={} count={} mounted=1",
            reason,
            count
        );
    }
}

fn is_valid_import_queue_app_id(app_id: &str) -> bool {
    !app_id.is_empty()
        && app_id.len() <= 128
        && app_id.is_ascii()
        && !app_id.contains(char::is_whitespace)
}

fn parse_import_queue_wayland_expected_app_id(line: &str) -> Option<&str> {
    let app_id = line.strip_prefix(IMPORT_QUEUE_WAYLAND_HINT_PREFIX)?.trim();
    if !is_valid_import_queue_app_id(app_id) {
        return None;
    }
    Some(app_id)
}

fn parse_import_queue_import_line_app_id(line: &str) -> Option<&str> {
    let mut tokens = line.split_ascii_whitespace();
    if tokens.next()? != "import" {
        return None;
    }
    for token in tokens {
        let Some(app_id) = token.strip_prefix("app_id=") else {
            continue;
        };
        if is_valid_import_queue_app_id(app_id) {
            return Some(app_id);
        }
        return None;
    }
    None
}

fn parse_wayland_expected_app_id_hint_record(line: &str) -> Option<(u64, &str)> {
    let mut tokens = line.split_ascii_whitespace();
    let seq = tokens.next()?.strip_prefix("seq=")?.parse::<u64>().ok()?;
    let app_id = tokens.next()?.strip_prefix("app_id=")?;
    if tokens.next().is_some() || seq == 0 || !is_valid_import_queue_app_id(app_id) {
        return None;
    }
    Some((seq, app_id))
}

fn poll_wayland_expected_app_id_hint_file() {
    if !import_queue_hotpath_enabled() {
        log_import_queue_hotpath_skip("mounted_logfs_hint");
        return;
    }
    let bytes = match ramfs().try_read_all(IMPORT_QUEUE_WAYLAND_HINT_PATH) {
        Ok(data) => data,
        Err(Error::NotFound) => return,
        Err(Error::WouldBlock) => return,
        Err(err) => {
            crate::serial_println!("[SHELL][IMPORT] wayland hint read err={:?}", err);
            return;
        }
    };
    let Ok(text) = core::str::from_utf8(bytes.as_slice()) else {
        return;
    };
    let Some((seq, app_id)) = text
        .lines()
        .find_map(|line| parse_wayland_expected_app_id_hint_record(line.trim()))
    else {
        return;
    };
    let last_seq = WAYLAND_EXPECTED_APP_ID_HINT_LAST_SEQ.load(AtomicOrdering::Relaxed);
    if last_seq == seq {
        return;
    }
    WAYLAND_EXPECTED_APP_ID_HINT_LAST_SEQ.store(seq, AtomicOrdering::Relaxed);
    crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
    crate::serial_println!(
        "[SHELL][IMPORT] wayland expected_app_id direct seq={} app_id={}",
        seq,
        app_id
    );
}

pub(crate) fn import_queue_poll(now_ms: u64) {
    let last = IMPORT_QUEUE_LAST_MS.load(AtomicOrdering::Relaxed);
    if now_ms.wrapping_sub(last) < IMPORT_QUEUE_POLL_MS {
        return;
    }
    IMPORT_QUEUE_LAST_MS.store(now_ms, AtomicOrdering::Relaxed);
    if !import_queue_hotpath_enabled() {
        log_import_queue_hotpath_skip("mounted_logfs_queue");
        return;
    }
    poll_wayland_expected_app_id_hint_file();
    let bytes = match ramfs().try_read_all(IMPORT_QUEUE_PATH) {
        Ok(data) => data,
        Err(Error::NotFound) => return,
        Err(Error::WouldBlock) => return,
        Err(err) => {
            crate::serial_println!("[SHELL][IMPORT] queue read err={:?}", err);
            return;
        }
    };
    for line in bytes.split(|b| *b == b'\n') {
        let Ok(text) = core::str::from_utf8(line) else {
            continue;
        };
        let trimmed = text.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(app_id) = parse_import_queue_wayland_expected_app_id(trimmed) {
            crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
            crate::serial_println!(
                "[SHELL][IMPORT] wayland expected_app_id hint app_id={}",
                app_id
            );
            continue;
        }
        if let Some(app_id) = parse_import_queue_import_line_app_id(trimmed) {
            crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
            crate::serial_println!(
                "[SHELL][IMPORT] wayland expected_app_id import_line app_id={}",
                app_id
            );
        }
        let chars: Vec<char> = trimmed.chars().collect();
        let seq = IMPORT_QUEUE_SEQ.fetch_add(1, AtomicOrdering::Relaxed);
        crate::shell::commands::handle_command_vec_with_meta(
            &chars,
            false,
            seq,
            crate::DISPATCH_SOURCE_INTERNAL,
        );
    }
    match ramfs().try_read_all(IMPORT_QUEUE_PATH) {
        Ok(current) if current == bytes => {
            if let Err(err) = ramfs().remove(IMPORT_QUEUE_PATH) {
                crate::serial_println!("[SHELL][IMPORT] queue remove err={:?}", err);
            }
        }
        Ok(current) if current.len() > bytes.len() && current.starts_with(bytes.as_slice()) => {
            let remain = &current[bytes.len()..];
            if let Err(err) = ramfs().write_all(IMPORT_QUEUE_PATH, remain) {
                crate::serial_println!("[SHELL][IMPORT] queue trim err={:?}", err);
            } else {
                crate::serial_println!(
                    "[SHELL][IMPORT] queue changed during poll trim_head consumed={} remain={}",
                    bytes.len(),
                    remain.len()
                );
            }
        }
        Ok(current) => {
            crate::serial_println!(
                "[SHELL][IMPORT] queue changed during poll keep_new latest={} current={}",
                bytes.len(),
                current.len()
            );
        }
        Err(Error::WouldBlock) => {}
        Err(Error::NotFound) => {}
        Err(err) => {
            crate::serial_println!("[SHELL][IMPORT] queue post-read err={:?}", err);
        }
    }
}

pub(crate) use crate::fs_shell::{FsData, FsName, ramfs};
#[cfg(feature = "task-permit-runner")]
pub(crate) use crate::permit_driver;
pub(crate) use crate::shell_gate::{
    DEFERRED_COMMAND_QUEUE, ENTER_BACKLOG_LIMIT, ENTER_BACKLOG_QUEUE, drive_enter_backlog_commands,
    enqueue_deferred_command, enqueue_enter_backlog_command, enter_backlog_bypass_enabled,
    enter_backlog_should_defer, gate_is_open, gate_swap_bool, log_deferred_queue_snapshot,
    log_enter_backlog_queue_snapshot, log_shell_command_gate_state, log_shell_input_state,
    replay_deferred_commands, replay_enter_backlog_commands, set_enter_backlog_bypass,
    storage_command_phase_allows_execution,
};
pub(crate) use crate::storage_admin::storage_cmd_backlog_snapshot;
pub(crate) use crate::storage_bootstrap::{
    KEY_BACKLOG_PAUSE_LOG_COUNT, KEY_INPUT_BACKLOG_PAUSE, STORAGE_BOOTSTRAP_CTX,
    STORAGE_BOOTSTRAP_PENDING, StorageBootstrapPhase, storage_bootstrap_clear,
    storage_bootstrap_done, storage_bootstrap_drive_once, storage_bootstrap_flag,
    storage_bootstrap_phase_label, storage_bootstrap_request, storage_bootstrap_stalled,
    storage_bootstrap_track_phase,
};
pub(crate) use crate::storage_swaptest::{
    STORAGE_SWAPTEST_PENDING, StorageSwapTestMode, storage_cmd_swap_test,
    storage_cmd_waitguard_recover, storage_cmd_waitguard_stats, storage_swaptest_can_execute,
    storage_swaptest_mode_current,
};
pub(crate) use crate::{
    drivers, fs_shell, heap, log_mesh, namespace_registry, orch_executor, orchestrator,
    stdout_ring, storage_bootstrap, storage_log, ui,
};
pub(crate) use abi::capability::CapabilityInfoV1;
pub(crate) use abi::spawn::{EntryKind, ImageKind, IntegrityPolicy, RuntimeId, SandboxServiceKind};
pub(crate) use alloc::format;
pub(crate) use heapless::{String as HString, Vec as HVec};
pub(crate) use ioos::proc as uproc;
pub(crate) use ioos::sched::{Policy, SCHED_DIFF_MAX_BATCH, SchedDiffEntry};
pub(crate) use ioos::{mem::PagePerm, pfault};
pub(crate) use kagiroi_compat_rt::{
    ResumeContext, exo_set_resume_with_context, storage, storage_client,
};
pub(crate) use libos_common::Error;
pub(crate) use libos_common::STDOUT_FD;
pub(crate) use libos_common::bootinfo::BootInfo;
pub(crate) use libos_common::fs::set_trace_hook;
pub(crate) use libos_common::proc::ProcStateV1;
pub(crate) use libos_common::spawn_policy;
pub(crate) use libos_common::spawn_request::SpawnRequestBuilder;
pub(crate) use libos_common::task::{TaskRuntime, WaitSet, waitset_without_cancel};
// The old Task contract is still driven only for the storage bootstrap task,
// and only without the task-permit runner (until #190; see runtime_tail).
#[cfg(not(feature = "task-permit-runner"))]
pub(crate) use libos_common::task::{Poll as TaskPoll, Task};
pub(crate) use orchestratoros::client::OrchestratorState;
pub(crate) use crate::util::sync::Mutex;

// DisplayOS の二重起動防止。_start が同一プロセス内で再入した場合は
// 重い初期化と全画面クリアをスキップし、軽量復帰パスへ渡す。
pub(crate) static DISPLAYOS_INIT_ONCE: AtomicBool = AtomicBool::new(false);

fn storage_rt_is_global_logfs_mounted_impl() -> bool {
    storage::is_global_logfs_mounted()
}

fn storage_rt_storage_pid_cached_impl() -> u32 {
    storage_client::storage_pid_cached()
}

fn storage_rt_storage_pid_live_impl() -> u32 {
    storage_client::storage_pid_live()
}

fn storage_rt_clear_storage_pid_cache_impl() {
    storage_client::clear_storage_pid_cache();
}

fn storage_rt_completion_cache_clear_impl(label: &'static str) -> usize {
    storage_client::completion_cache_clear(label)
}

fn storage_rt_completion_cache_peek_seq_impl() -> Option<u64> {
    storage_client::completion_cache_peek_seq()
}

fn storage_rt_wait_guard_stats_snapshot_impl() -> kagiroi_rt::storage::WaitGuardStatsSnapshot {
    let snapshot = storage_client::wait_guard_stats_snapshot();
    kagiroi_rt::storage::WaitGuardStatsSnapshot {
        activate: snapshot.activate,
        skip: snapshot.skip,
        drop_count: snapshot.drop_count,
        wait_seq: snapshot.wait_seq,
        wait_active: snapshot.wait_active,
        wait_rsp: snapshot.wait_rsp,
        wait_rip: snapshot.wait_rip,
        active_debug_id: snapshot.active_debug_id,
        conflict_count: snapshot.conflict_count,
        recovery_count: snapshot.recovery_count,
        drain_total: snapshot.drain_total,
        force_pop_rearm: snapshot.force_pop_rearm,
        cache_len: snapshot.cache_len,
    }
}

pub(crate) fn ensure_storage_runtime_facade() {
    if STORAGE_RT_FACADE_READY.swap(true, AtomicOrdering::AcqRel) {
        return;
    }
    kagiroi_rt::storage::install_hooks(kagiroi_rt::storage::StorageHooks {
        is_global_logfs_mounted: storage_rt_is_global_logfs_mounted_impl,
        storage_pid_cached: storage_rt_storage_pid_cached_impl,
        storage_pid_live: storage_rt_storage_pid_live_impl,
        clear_storage_pid_cache: storage_rt_clear_storage_pid_cache_impl,
        completion_cache_clear: storage_rt_completion_cache_clear_impl,
        completion_cache_peek_seq: storage_rt_completion_cache_peek_seq_impl,
        wait_guard_stats_snapshot: storage_rt_wait_guard_stats_snapshot_impl,
    });
}

pub(crate) fn storage_is_global_logfs_mounted() -> bool {
    ensure_storage_runtime_facade();
    kagiroi_rt::storage::is_global_logfs_mounted()
}

pub(crate) fn storage_pid_cached() -> u32 {
    ensure_storage_runtime_facade();
    kagiroi_rt::storage::storage_pid_cached()
}

pub(crate) fn storage_pid_live() -> u32 {
    ensure_storage_runtime_facade();
    kagiroi_rt::storage::storage_pid_live()
}

pub(crate) fn storage_completion_cache_peek_seq() -> Option<u64> {
    ensure_storage_runtime_facade();
    kagiroi_rt::storage::completion_cache_peek_seq()
}

pub(crate) fn storage_wait_guard_stats_snapshot() -> kagiroi_rt::storage::WaitGuardStatsSnapshot {
    ensure_storage_runtime_facade();
    kagiroi_rt::storage::wait_guard_stats_snapshot()
}

pub(crate) fn storage_bootstrap_post_mount_allow(
    has_pending: bool,
    phase: StorageBootstrapPhase,
) -> (bool, u32) {
    storage_bootstrap::storage_bootstrap_post_mount_allow(has_pending, phase)
}

// ANSI パーサの共有状態は display_state に集約
// 詳細診断を抑制（必要時のみ true）

// カーネルからの復帰用スタック（ユーザ空間）: 呼び出し連鎖で数KB以上使う可能性があるため64KiB確保
pub(crate) const RESUME_STACK_SIZE: usize = 256 * 1024;
pub(crate) const RESUME_STACK_GUARD: usize = 64 * 1024;
pub(crate) const RESUME_STACK_TOTAL: usize = RESUME_STACK_SIZE + RESUME_STACK_GUARD;

// aarch64 の rootless (userhi12) に収まる固定UVAを選ぶ。
#[cfg(target_arch = "aarch64")]
pub(crate) const PF_DEMO_BASE: usize = 0x0000_0003_3500_0000;
#[cfg(not(target_arch = "aarch64"))]
pub(crate) const PF_DEMO_BASE: usize = 0x0000_7000_0000_0000;
pub(crate) const PF_DEMO_LEN: usize = 4 * 1024 * 1024; // 4 MiB
pub(crate) const PF_DEMO_PAGE_BYTES: usize = 4096;
pub(crate) const PF_DEMO_PAGE_COUNT: usize = PF_DEMO_LEN / PF_DEMO_PAGE_BYTES;
pub(crate) const PF_DEMO_TOUCH_LIMIT: usize = 128;
pub(crate) const PF_DEMO_DEFAULT_FILL: u8 = 0xA5;
pub(crate) static LAST_TOUCH_PAGES: AtomicUsize = AtomicUsize::new(0);
pub(crate) static LAST_TOUCH_FILL: AtomicUsize = AtomicUsize::new(PF_DEMO_DEFAULT_FILL as usize);

pub(crate) static RESUME_STACK_BASE_USIZE: AtomicUsize = AtomicUsize::new(0);
pub(crate) static AUTO_STORAGE_BOOTSTRAP: AtomicBool = AtomicBool::new(false);
pub(crate) static AUTO_FENCE_SCHEDULED: AtomicBool = AtomicBool::new(false);
// StorageOS 起動を _start 初期化から切り離し、メインループ側で型付きドライブする。
// 起動時の同期ブロックを避けるためデフォルトを false へ戻す。
pub(crate) const STORAGE_BOOT_EAGER: bool = false;
pub(crate) static LAST_SHELL_DISPATCH_SEQ: AtomicU64 = AtomicU64::new(0);
pub(crate) static LAST_SHELL_DISPATCH_SOURCE: AtomicU8 = AtomicU8::new(0);
pub(crate) static LAST_SHELL_LOOP_PHASE: AtomicU8 = AtomicU8::new(u8::MAX);
pub(crate) static LAST_SHELL_LOOP_TSC: AtomicU64 = AtomicU64::new(0);
pub(crate) static SHELL_LOOP_PHASE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) const DISPATCH_SOURCE_IMMEDIATE: u8 = 1;
pub(crate) const DISPATCH_SOURCE_BACKLOG: u8 = 2;
pub(crate) const DISPATCH_SOURCE_DEFERRED: u8 = 3;
pub(crate) const DISPATCH_SOURCE_INTERNAL: u8 = 4;
pub(crate) static RESUME_POINT_LOG_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static RESUME_QUICK_LOG_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static RUN_SHELL_ENTER_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static HANDLE_COMMAND_LOG_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static SHELL_LINEBUF_SEQ: AtomicU64 = AtomicU64::new(0);
pub(crate) static SHELL_ENTER_SEQ: AtomicU64 = AtomicU64::new(0);
pub(crate) static KEY_CHAR_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static KEY_ENTER_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static LOOP_POST_LAUNCH_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static STORAGE_SCHED_NUDGE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static MAIN_LOOP_HEARTBEAT_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static MAIN_LOOP_HB: AtomicU64 = AtomicU64::new(0);
pub(crate) static POLL_BATCH_ENTER_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static POLL_BATCH_IDLE_COUNT: AtomicUsize = AtomicUsize::new(0);
pub(crate) static MAIN_LOOP_ENTRY_LOG: AtomicUsize = AtomicUsize::new(0);
// M5 の新しい完了条件では自動 poweroff は不要。必要になれば true に戻す。
pub(crate) const AUTO_POWEROFF_ENABLED: bool = false;
pub(crate) const KEY_LOOP_LOG_LIMIT: usize = 256;
pub(crate) const POLL_BATCH_LOG_LIMIT: usize = 128;
pub(crate) const KEY_EVENT_LOG_LIMIT: usize = 64;
pub(crate) const SHELL_INPUT_BATCH_LIMIT: usize = 256;
pub(crate) const POWEROFF_CMD: [char; 8] = ['p', 'o', 'w', 'e', 'r', 'o', 'f', 'f'];

pub(crate) fn storage_auto_bootstrap_enabled() -> bool {
    AUTO_STORAGE_BOOTSTRAP.load(AtomicOrdering::Acquire)
}

pub(crate) fn storage_auto_bootstrap_set(enabled: bool, reason: &'static str) {
    let prev = AUTO_STORAGE_BOOTSTRAP.swap(enabled, AtomicOrdering::AcqRel);
    if prev != enabled {
        crate::serial_println!(
            "[FS] storage auto_bootstrap={} reason={} prev={}",
            enabled as u8,
            reason,
            prev as u8
        );
    }
}

pub(crate) fn storage_auto_bootstrap_kick(reason: &'static str) -> bool {
    if !storage_auto_bootstrap_enabled() {
        return false;
    }
    if storage_is_global_logfs_mounted() {
        return false;
    }
    let now_ms = crate::orchestrator::monotonic_ms();
    let _ = crate::storage_bootstrap::storage_bootstrap_probe_namespace(reason);
    let _ = crate::storage_bootstrap::storage_bootstrap_request(reason);
    crate::orchestrator::orchestrator_autobootstrap_storage(now_ms);
    crate::serial_println!("[FS] storage auto_bootstrap kick reason={}", reason);
    true
}

#[inline]
pub(crate) unsafe fn display_state_mut() -> &'static mut crate::host::display_state::DisplayState {
    unsafe { &mut *crate::host::display_state::state_ptr() }
}

#[inline]
pub(crate) unsafe fn display_state_ref() -> &'static crate::host::display_state::DisplayState {
    unsafe { &*crate::host::display_state::state_ptr() }
}

#[derive(Clone, Copy)]
pub(crate) struct LoopWitness {
    entered_ms: u64,
    last_ms: u64,
    ticks: u64,
}

impl LoopWitness {
    pub(crate) fn enter(now_ms: u64) -> Self {
        MAIN_LOOP_ENTERED.store(true, AtomicOrdering::Release);
        crate::serial_println!("[FS] main_loop_entered t={}ms", now_ms);
        shell_storage_log("main_loop_entered", |log| {
            log.dec("t_ms", now_ms);
        });
        Self {
            entered_ms: now_ms,
            last_ms: now_ms,
            ticks: 0,
        }
    }

    pub(crate) fn touch(&mut self, now_ms: u64) {
        self.last_ms = now_ms;
        self.ticks = self.ticks.wrapping_add(1);
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WaitProduct {
    input: WaitSet,
    render: WaitSet,
    storage: WaitSet,
}

impl WaitProduct {
    pub(crate) fn new() -> Self {
        Self {
            input: WaitSet::NONE,
            render: WaitSet::NONE,
            storage: WaitSet::NONE,
        }
    }

    fn push(&mut self, ws: WaitSet) {
        if ws.contains(WaitSet::CANCEL) {
            return;
        }
        let w = waitset_without_cancel(ws);
        if w.is_empty() {
            return;
        }
        if w.intersects(WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::IRQ_OTHER) {
            self.input |= w & (WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::IRQ_OTHER);
        }
        if w.contains(WaitSet::IPC_STOR) {
            self.storage |= WaitSet::IPC_STOR;
        }
        if w.contains(WaitSet::TIMER0) {
            self.render |= WaitSet::TIMER0;
        }
    }

    fn add_input(&mut self, ws: WaitSet) {
        self.push(ws & (WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::IRQ_OTHER));
    }

    pub(crate) fn add_render(&mut self, ws: WaitSet) {
        self.push(ws & WaitSet::TIMER0);
    }

    pub(crate) fn add_storage(&mut self, ws: WaitSet) {
        self.push(ws & WaitSet::IPC_STOR);
    }

    pub(crate) fn ensure(self) -> WaitSet {
        let mut combined = self.input | self.render | self.storage;
        if combined.is_empty() {
            return WaitSet::TIMER0;
        }
        // 入力はポーリング経路も併用するため、IRQ だけで待たず必ず TIMER0 を添える。
        if waitset_without_cancel(self.input)
            .intersects(WaitSet::IRQ_KBD | WaitSet::IRQ_MOUSE | WaitSet::IRQ_OTHER)
            && !combined.contains(WaitSet::TIMER0)
        {
            combined |= WaitSet::TIMER0;
        }
        // ストレージ単独待ちで wake が来ないケースを避けるため、安全側で TIMER0 を併用
        if waitset_without_cancel(combined) == WaitSet::IPC_STOR {
            combined |= WaitSet::TIMER0;
        }
        combined
    }

    pub(crate) fn bits(&self) -> u64 {
        self.ensure().bits()
    }

    fn has_mouse(&self) -> bool {
        self.input.contains(WaitSet::IRQ_MOUSE)
    }

    fn has_keyboard(&self) -> bool {
        self.input.contains(WaitSet::IRQ_KBD)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct WaitPlan {
    product: WaitProduct,
}

impl WaitPlan {
    pub(crate) fn new() -> Self {
        Self {
            product: WaitProduct::new(),
        }
    }

    pub(crate) fn add(&mut self, ws: WaitSet) {
        self.product.push(ws);
    }

    pub(crate) fn add_input(&mut self, ws: WaitSet) {
        self.product.add_input(ws);
    }

    pub(crate) fn add_render(&mut self, ws: WaitSet) {
        self.product.add_render(ws);
    }

    pub(crate) fn add_storage(&mut self, ws: WaitSet) {
        self.product.add_storage(ws);
    }

    pub(crate) fn ensure(self) -> WaitSet {
        self.product.ensure()
    }

    pub(crate) fn bits(&self) -> u64 {
        self.product.bits()
    }

    fn has_mouse_wait(&self) -> bool {
        self.product.has_mouse()
    }

    fn has_keyboard_wait(&self) -> bool {
        self.product.has_keyboard()
    }
}

#[derive(Clone, Copy)]
pub(crate) struct InputWitness {
    backlog_after: usize,
}

impl InputWitness {
    pub(crate) fn capture() -> Self {
        Self { backlog_after: 0 }
    }

    pub(crate) fn observe_after(&mut self) {
        self.backlog_after = drivers::keyboard::ring_backlog_len();
    }

    pub(crate) fn enforce(&self, plan: &mut WaitPlan) {
        if self.backlog_after > 0 {
            plan.add_input(WaitSet::IRQ_KBD);
        }
    }

    pub(crate) fn seal(&self, plan: &WaitPlan) {
        if self.backlog_after > 0 && !plan.has_keyboard_wait() {
            crate::serial_println!(
                "[SHELL][INPUT][WARN] backlog={} but IRQ_KBD not armed",
                self.backlog_after
            );
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct PointerWitness {
    before: u64,
    after: u64,
}

impl PointerWitness {
    pub(crate) fn capture() -> Self {
        Self {
            before: ui_runtime::last_pointer_pack(),
            after: 0,
        }
    }

    pub(crate) fn observe_after(&mut self) {
        self.after = ui_runtime::last_pointer_pack();
    }

    pub(crate) fn changed(&self) -> bool {
        self.after != 0 && self.after != self.before
    }

    pub(crate) fn enforce(&self, plan: &mut WaitPlan) {
        if self.changed() {
            plan.add_input(WaitSet::IRQ_MOUSE);
        }
    }

    pub(crate) fn seal(&self, plan: &WaitPlan) {
        if self.changed() && !plan.has_mouse_wait() {
            crate::serial_println!("[SHELL][INPUT][WARN] pointer changed but IRQ_MOUSE not armed");
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RenderWitness {
    dirty_before: bool,
    pending_before: bool,
    requested: bool,
    presented: bool,
    present_before: u32,
    present_after: u32,
}

pub(crate) const RENDER_PENDING_STALL_LIMIT: u32 = 64;
pub(crate) static RENDER_PENDING_STREAK: AtomicU32 = AtomicU32::new(0);

impl RenderWitness {
    pub(crate) fn capture() -> Self {
        Self {
            dirty_before: ui::compositor::is_dirty(),
            pending_before: ui_runtime::render_pending(),
            requested: false,
            presented: false,
            present_before: ui::compositor::present_count(),
            present_after: ui::compositor::present_count(),
        }
    }

    pub(crate) fn note_request(&mut self) {
        self.requested = true;
    }

    pub(crate) fn note_present(&mut self) {
        self.present_after = ui::compositor::present_count();
        if self.present_after > self.present_before {
            self.presented = true;
        }
    }

    pub(crate) fn seal(self) {
        let pending_after = ui_runtime::render_pending();
        if self.dirty_before && !self.pending_before && !self.requested && !self.presented {
            static DIRTY_WITHOUT_REQUEST_WARN: AtomicU32 = AtomicU32::new(0);
            let n = DIRTY_WITHOUT_REQUEST_WARN.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!("[GUI][RENDER][WARN] dirty seen but no render requested");
            }
        }
        if self.requested && !self.presented && !pending_after {
            static REQUEST_WITHOUT_PRESENT_WARN: AtomicU32 = AtomicU32::new(0);
            let n = REQUEST_WITHOUT_PRESENT_WARN.fetch_add(1, AtomicOrdering::Relaxed);
            if n < 8 || n.is_power_of_two() {
                crate::serial_println!(
                    "[GUI][RENDER][WARN] render requested but present not observed"
                );
            }
        }
        if pending_after && !self.presented {
            let streak = RENDER_PENDING_STREAK.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if streak < 8 || streak.is_power_of_two() {
                static PENDING_WARN_OUTPUT: AtomicU32 = AtomicU32::new(0);
                let draws = ui::compositor::draw_call_count();
                let presents = ui::compositor::present_count();
                libos_common::diagnostic_text::emit(
                    &PENDING_WARN_OUTPUT,
                    streak < RENDER_PENDING_STALL_LIMIT,
                    |_| {
                        crate::serial_println!(
                            "[GUI][RENDER][WARN] pending_streak={} draws={} presents={}",
                            streak,
                            draws,
                            presents
                        )
                    },
                );
            }
            if streak >= RENDER_PENDING_STALL_LIMIT {
                let cleared = ui_runtime::clear_render_pending_if_empty("render-witness-stall");
                if cleared {
                    ui::compositor::mark_dirty_tag("render-witness-stall");
                    ui::compositor::force_present_once();
                    ui_runtime::request_render(RenderRequest::force_full("render-witness-stall"));
                }
                drivers::framebuffer::hud_render();
                crate::serial_println!(
                    "[GUI][RENDER][FAILSAFE] streak={} cleared={} dirty={} pending_before={} draws={} presents_before={} presents_after={} pending_after={}",
                    streak,
                    cleared as u8,
                    self.dirty_before as u8,
                    self.pending_before as u8,
                    ui::compositor::draw_call_count(),
                    self.present_before,
                    self.present_after,
                    pending_after as u8
                );
            }
        } else {
            RENDER_PENDING_STREAK.store(0, AtomicOrdering::Relaxed);
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CacheWitness {
    phase: StorageBootstrapPhase,
    pending_seq: Option<NonZeroU64>,
    cache_peek: Option<NonZeroU64>,
}

impl CacheWitness {
    pub(crate) fn capture(label: &'static str) -> Self {
        let (phase, pending_seq_raw) = {
            let ctx = STORAGE_BOOTSTRAP_CTX.lock();
            (ctx.phase, ctx.pending_seq_value())
        };
        let pending_seq = NonZeroU64::new(pending_seq_raw);
        let cache_peek = storage_completion_cache_peek_seq().and_then(NonZeroU64::new);
        if matches!(
            phase,
            StorageBootstrapPhase::Identify { .. }
                | StorageBootstrapPhase::IdentifyWait { .. }
                | StorageBootstrapPhase::IdentifyBackoff { .. }
        ) && pending_seq.is_none()
        {
            crate::serial_println!(
                "[SHELL][CACHEM][WARN] {} active phase without pending seq cache_peek=0x{:016x}",
                label,
                cache_peek.map(|v| v.get()).unwrap_or(0)
            );
        }
        Self {
            phase,
            pending_seq,
            cache_peek,
        }
    }

    pub(crate) fn wait_hint(&self) -> WaitSet {
        if self.armed_seq().is_some() {
            WaitSet::IPC_STOR
        } else {
            WaitSet::NONE
        }
    }

    fn is_identify_phase(&self) -> bool {
        matches!(
            self.phase,
            StorageBootstrapPhase::Identify { .. }
                | StorageBootstrapPhase::IdentifyWait { .. }
                | StorageBootstrapPhase::IdentifyBackoff { .. }
        )
    }

    fn armed_seq(&self) -> Option<NonZeroU64> {
        if self.is_identify_phase() {
            self.pending_seq.or(self.cache_peek)
        } else {
            None
        }
    }

    pub(crate) fn drain_once(self, label: &'static str) {
        if !self.is_identify_phase() {
            return;
        }
        if let Some(seq) = self.armed_seq() {
            storage_client::resume_dispatch();
            let drained = if storage_bootstrap::storage_bootstrap_blocking_allowed() {
                match storage_client::wait_for_completion(seq.get()) {
                    Ok(entry) => Some(entry),
                    Err(Error::NotFound) => None,
                    Err(err) => {
                        crate::serial_println!(
                            "[SHELL][CACHEM] drain {} err={:?} seq=0x{:016x}",
                            label,
                            err,
                            seq.get()
                        );
                        return;
                    }
                }
            } else {
                match storage_client::poll_completion_for_seq(seq.get()) {
                    Ok(Some(entry)) => Some(entry),
                    Ok(None) | Err(Error::NotFound) => None,
                    Err(err) => {
                        crate::serial_println!(
                            "[SHELL][CACHEM] drain {} err={:?} seq=0x{:016x}",
                            label,
                            err,
                            seq.get()
                        );
                        return;
                    }
                }
            };
            match drained {
                Some(entry) => {
                    crate::serial_println!(
                        "[SHELL][CACHEM] drain {} seq=0x{:016x} status=0x{:04x}",
                        label,
                        entry.seq_no,
                        entry.status
                    );
                    if entry.seq_no == seq.get() {
                        storage_bootstrap::storage_handle_identify_completion(entry);
                    } else {
                        crate::serial_println!(
                            "[SHELL][CACHEM][WARN] drain {} mismatch target=0x{:016x} got=0x{:016x}",
                            label,
                            seq.get(),
                            entry.seq_no
                        );
                    }
                }
                None => {
                    crate::serial_println!(
                        "[SHELL][CACHEM] drain {} miss seq=0x{:016x}",
                        label,
                        seq.get()
                    );
                }
            }
        }
    }
}
pub(crate) static LINEBUF_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(feature = "task-permit-runner")]
pub(crate) static SCHED_SHARED_DUMMY: permit_driver::SchedShared = permit_driver::SchedShared {
    need_resched: 0,
    handoff_armed: 0,
    epoch: 0,
};

pub(crate) struct ShellCtx {
    pub(crate) pending_storage_bootstrap: bool,
    pub(crate) line_buf: Vec<char>,
    pub(crate) line_len: usize,
    pub(crate) cursor: usize,
    /// The edit line's undo, redo and killed text.
    pub(crate) edits: crate::shell::line_edit::LineEdits,
    pub(crate) prompt_drawn_last: bool,
    pub(crate) blink_tick: u32,
    pub(crate) hb_count: u64,
    pub(crate) last_idle_ms: u64,
    pub(crate) last_now_ms: u64,
    pub(crate) idle_stall_count: u32,
    pub(crate) last_sched_ticks: u64,
    pub(crate) loop_witness: Option<LoopWitness>,
    pub(crate) input_probe_done: bool,
    pub(crate) poweroff_armed: bool,
    pub(crate) pager_state: Option<crate::shell_utils::PagerState>,
    pub(crate) reverse_isearch: Option<crate::shell::commands::ReverseISearchState>,
    /// The output's search, a paste waiting, lines run one by one.
    pub(crate) tools: crate::shell::term_tools::TermTools,
    pub(crate) composer: crate::ui::ime::Composer,
    pub(crate) line_selection_anchor: Option<usize>,
    pub(crate) mouse_prev_buttons: u8,
    pub(crate) orch_rt: orch_executor::DisplayRuntime,
    pub(crate) orch_task: orch_executor::OrchPeriodicTask,
    pub(crate) input_task: InputPollTask,
    pub(crate) render_task: RenderTask,
    pub(crate) storage_task: storage_bootstrap::StorageBootstrapTask,
    pub(crate) storage_ctx: storage_bootstrap::StorageBootstrapTaskCtx,
}
