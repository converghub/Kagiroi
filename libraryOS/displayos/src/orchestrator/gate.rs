use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};

use crate::util::sync::Mutex;

use crate::drivers;
use crate::orchestrator;
use crate::{
    ShellSubmitMeta, StorageBootstrapPhase, serial_println, shell_storage_log,
    storage_bootstrap_phase_label,
};

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GateState {
    Locked = 0,
    Deferred = 1,
    Open = 2,
}

pub(crate) struct AtomicGateState {
    inner: AtomicU8,
}

impl AtomicGateState {
    const fn new(state: GateState) -> Self {
        Self {
            inner: AtomicU8::new(state as u8),
        }
    }
    fn load(&self) -> GateState {
        match self.inner.load(AtomicOrdering::Acquire) {
            1 => GateState::Deferred,
            2 => GateState::Open,
            _ => GateState::Locked,
        }
    }
    fn store(&self, state: GateState) {
        self.inner.store(state as u8, AtomicOrdering::Release);
    }
    fn swap(&self, state: GateState) -> GateState {
        match self.inner.swap(state as u8, AtomicOrdering::AcqRel) {
            1 => GateState::Deferred,
            2 => GateState::Open,
            _ => GateState::Locked,
        }
    }
}

pub(crate) static STORAGE_COMMAND_GATE: AtomicGateState = AtomicGateState::new(GateState::Locked);
pub(crate) static DEFERRED_COMMAND_QUEUE: Mutex<VecDeque<Vec<char>>> = Mutex::new(VecDeque::new());
pub(crate) static ENTER_BACKLOG_QUEUE: Mutex<VecDeque<EnterBacklogEntry>> =
    Mutex::new(VecDeque::new());
pub(crate) static ENTER_BACKLOG_BYPASS: AtomicBool = AtomicBool::new(false);

static SHELL_INPUT_STATE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static ENTER_BACKLOG_FORCE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) const MAX_DEFERRED_COMMANDS: usize = 32;
pub(crate) const ENTER_BACKLOG_LIMIT: usize = 16;
const ENTER_BACKLOG_FORCE_THRESHOLD: u64 = 32;
const COMMAND_QUEUE_DUMP_LIMIT: usize = 8;

#[inline]
pub(crate) fn gate_state() -> GateState {
    STORAGE_COMMAND_GATE.load()
}

#[inline]
pub(crate) fn gate_is_open() -> bool {
    matches!(gate_state(), GateState::Open)
}

#[inline]
pub(crate) fn gate_set(state: GateState) {
    STORAGE_COMMAND_GATE.store(state);
}

#[inline]
pub(crate) fn gate_open() {
    STORAGE_COMMAND_GATE.store(GateState::Open);
}

#[inline]
pub(crate) fn gate_swap(state: GateState) -> GateState {
    STORAGE_COMMAND_GATE.swap(state)
}

// Compatibility with callers that only distinguish open and locked.
#[inline]
pub(crate) fn gate_swap_bool(val: bool) -> bool {
    let prev = gate_swap(if val {
        GateState::Open
    } else {
        GateState::Locked
    });
    matches!(prev, GateState::Open)
}

#[derive(Clone)]
pub(crate) struct EnterBacklogEntry {
    pub(crate) line: Vec<char>,
    pub(crate) line_seq: u64,
    pub(crate) gate_unlocked: bool,
    pub(crate) bootstrap_phase: StorageBootstrapPhase,
    pub(crate) bootstrap_pending: bool,
    pub(crate) pending_seq: u64,
    pub(crate) deferred_len: usize,
    pub(crate) queue_len_at_enqueue: usize,
    pub(crate) tsc_enter: u64,
    pub(crate) key_backlog: usize,
    pub(crate) ring_read: u32,
    pub(crate) ring_write: u32,
    pub(crate) ring_bound: bool,
}

pub(crate) trait ShellQueueEntrySnapshot {
    fn snapshot_text(&self) -> String;
}

/// The one rule for what a log may say of a line that waits (`shell::commands`).
fn shell_queue_snapshot_text(raw: &[char]) -> String {
    match crate::shell::commands::shell_command_redaction_text(raw) {
        Some(instead) => String::from(instead),
        None => raw.iter().collect(),
    }
}

impl ShellQueueEntrySnapshot for Vec<char> {
    fn snapshot_text(&self) -> String {
        shell_queue_snapshot_text(self)
    }
}

impl ShellQueueEntrySnapshot for EnterBacklogEntry {
    fn snapshot_text(&self) -> String {
        shell_queue_snapshot_text(&self.line)
    }
}

fn snapshot_command_queue<T: ShellQueueEntrySnapshot>(
    queue: &Mutex<VecDeque<T>>,
    limit: usize,
) -> (usize, alloc::vec::Vec<String>) {
    let mut entries = alloc::vec::Vec::new();
    let len;
    {
        let guard = queue.lock();
        len = guard.len();
        for cmd in guard.iter().take(limit) {
            entries.push(cmd.snapshot_text());
        }
    }
    (len, entries)
}

fn log_command_queue_snapshot<T: ShellQueueEntrySnapshot>(
    queue_name: &str,
    label: &str,
    queue: &Mutex<VecDeque<T>>,
) {
    let (len, entries) = snapshot_command_queue(queue, COMMAND_QUEUE_DUMP_LIMIT);
    serial_println!(
        "[SHELL] queue snapshot name={} label={} len={} dump={}",
        queue_name,
        label,
        len,
        entries.len()
    );
    shell_storage_log("shell_command_queue_snapshot", |log| {
        log.note("queue", queue_name);
        log.note("label", label);
        log.dec("len", len as u64);
        log.dec("dump", entries.len() as u64);
    });
    for (idx, text) in entries.iter().enumerate() {
        serial_println!(
            "[SHELL] queue entry name={} idx={} cmd=\"{}\"",
            queue_name,
            idx,
            text
        );
        shell_storage_log("shell_command_queue_entry", |log| {
            log.note("queue", queue_name);
            log.note("label", label);
            log.dec("idx", idx as u64);
            log.dec("len", len as u64);
            log.note("cmd", text.as_str());
        });
    }
    if len > entries.len() {
        serial_println!(
            "[SHELL] queue snapshot name={} label={} truncated remaining={}",
            queue_name,
            label,
            len - entries.len()
        );
    }
}

pub(crate) fn log_deferred_queue_snapshot(label: &str) {
    log_command_queue_snapshot("deferred", label, &DEFERRED_COMMAND_QUEUE);
}

pub(crate) fn log_enter_backlog_queue_snapshot(label: &str) {
    log_command_queue_snapshot("enter_backlog", label, &ENTER_BACKLOG_QUEUE);
    log_enter_backlog_entry_details(label);
}

fn log_enter_backlog_entry_details(label: &str) {
    let entries = {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        queue
            .iter()
            .take(COMMAND_QUEUE_DUMP_LIMIT)
            .cloned()
            .collect::<Vec<EnterBacklogEntry>>()
    };
    let total_len = {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        queue.len()
    };
    for (idx, entry) in entries.iter().enumerate() {
        let text = shell_queue_snapshot_text(&entry.line);
        serial_println!(
            "[SHELL] enter backlog entry idx={} seq={} gate={} phase={} pending={} deferred_len={} enqueue_len={} key_backlog={} ring_read=0x{:08x} ring_write=0x{:08x} ring_bound={} tsc=0x{:016x} cmd=\"{}\"",
            idx,
            entry.line_seq,
            entry.gate_unlocked as u8,
            storage_bootstrap_phase_label(entry.bootstrap_phase),
            entry.bootstrap_pending as u8,
            entry.deferred_len,
            entry.queue_len_at_enqueue,
            entry.key_backlog,
            entry.ring_read,
            entry.ring_write,
            entry.ring_bound as u8,
            entry.tsc_enter,
            text
        );
        shell_storage_log("shell_enter_backlog_entry", |log| {
            log.note("label", label);
            log.dec("idx", idx as u64);
            log.dec("len", total_len as u64);
            log.dec("line_seq", entry.line_seq);
            log.phase(storage_bootstrap_phase_label(entry.bootstrap_phase));
            log.seq(entry.pending_seq);
            log.bool_flag("gate_unlocked", entry.gate_unlocked);
            log.bool_flag("bootstrap_pending", entry.bootstrap_pending);
            log.dec("deferred_len", entry.deferred_len as u64);
            log.dec("queue_len", entry.queue_len_at_enqueue as u64);
            log.dec("key_backlog", entry.key_backlog as u64);
            log.hex("ring_read", entry.ring_read as u64);
            log.hex("ring_write", entry.ring_write as u64);
            log.bool_flag("ring_bound", entry.ring_bound);
            log.hex("tsc", entry.tsc_enter);
        });
    }
}

pub(crate) fn log_shell_input_state(label: &str) {
    if !crate::SHELL_TRACE_ENABLED {
        let _ = label;
        return;
    }
    let sample = SHELL_INPUT_STATE_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let key_backlog = drivers::keyboard::ring_backlog_len();
    let enter_len = {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        queue.len()
    };
    let deferred_len = {
        let queue = DEFERRED_COMMAND_QUEUE.lock();
        queue.len()
    };
    let gate_unlocked = gate_is_open();
    let bypass = ENTER_BACKLOG_BYPASS.load(AtomicOrdering::Acquire);
    let (phase, pending_seq, wait_attempts) = {
        let ctx = crate::STORAGE_BOOTSTRAP_CTX.lock();
        (
            ctx.phase,
            ctx.phase.pending_seq().map(|v| v.get()).unwrap_or(0),
            ctx.wait_attempts,
        )
    };
    let bootstrap_pending = crate::storage_bootstrap_flag();
    serial_println!(
        "[FSDBG] shell input state label={} sample={} backlog={} enter_queue={} deferred_queue={} gate={} bypass={} phase={:?} pending_seq=0x{:016x} wait_attempts={} bootstrap_pending={}",
        label,
        sample + 1,
        key_backlog,
        enter_len,
        deferred_len,
        gate_unlocked as u8,
        bypass as u8,
        phase,
        pending_seq,
        wait_attempts,
        bootstrap_pending as u8
    );
    shell_storage_log("shell_input_state", |log| {
        log.note("label", label);
        log.dec("backlog", key_backlog as u64);
        log.dec("enter_queue", enter_len as u64);
        log.dec("deferred_queue", deferred_len as u64);
        log.bool_flag("gate_unlocked", gate_unlocked);
        log.bool_flag("bypass", bypass);
        log.phase(storage_bootstrap_phase_label(phase));
        log.seq(pending_seq);
        log.dec("wait_attempts", wait_attempts as u64);
        log.bool_flag("bootstrap_pending", bootstrap_pending);
    });
}

pub(crate) fn enter_backlog_bypass_enabled() -> bool {
    ENTER_BACKLOG_BYPASS.load(AtomicOrdering::Acquire)
}

pub(crate) fn enter_backlog_should_defer(backlog: usize) -> bool {
    !enter_backlog_bypass_enabled() && backlog > ENTER_BACKLOG_LIMIT
}

pub(crate) fn set_enter_backlog_bypass(enabled: bool, reason: &str) -> bool {
    let prev = ENTER_BACKLOG_BYPASS.swap(enabled, AtomicOrdering::SeqCst);
    if prev != enabled {
        serial_println!(
            "[SHELL] enter backlog bypass {} -> {} reason={}",
            prev as u8,
            enabled as u8,
            reason
        );
        shell_storage_log("shell_enter_backlog_bypass", |log| {
            log.note("reason", reason);
            log.bool_flag("enabled", enabled);
        });
    } else {
        shell_storage_log("shell_enter_backlog_bypass", |log| {
            log.note("reason", reason);
            log.bool_flag("enabled", enabled);
            log.bool_flag("unchanged", true);
        });
    }
    enabled
}

pub(crate) fn storage_command_phase_allows_execution() -> bool {
    gate_is_open()
}

pub(crate) fn enqueue_deferred_command(cmd: &[char], phase: StorageBootstrapPhase) {
    let owned: Vec<char> = cmd.to_vec();
    let mut queue = DEFERRED_COMMAND_QUEUE.lock();
    if queue.len() >= MAX_DEFERRED_COMMANDS {
        queue.pop_front();
        serial_println!(
            "[SHELL] deferred command queue full; dropping oldest (cap={})",
            MAX_DEFERRED_COMMANDS
        );
    }
    let len = owned.len();
    queue.push_back(owned);
    serial_println!(
        "[SHELL] command deferred phase={:?} len={} queued={} gate_state={:?}",
        phase,
        len,
        queue.len(),
        gate_state()
    );
    shell_storage_log("shell_command_deferred", |log| {
        log.phase(storage_bootstrap_phase_label(phase));
        log.dec("len", len as u64);
        log.dec("queued", queue.len() as u64);
        log.note("gate_state", format!("{:?}", gate_state()).as_str());
    });
}

pub(crate) fn replay_deferred_commands(label: &str) {
    {
        let queue = DEFERRED_COMMAND_QUEUE.lock();
        if queue.is_empty() {
            return;
        }
    }
    let snapshot_label = format!("replay-{label}");
    log_deferred_queue_snapshot(&snapshot_label);
    let drained = {
        let mut queue = DEFERRED_COMMAND_QUEUE.lock();
        serial_println!(
            "[SHELL] replaying deferred commands count={} label={} gate_state={:?}",
            queue.len(),
            label,
            gate_state()
        );
        shell_storage_log("shell_deferred_replay", |log| {
            log.note("label", label);
            log.dec("count", queue.len() as u64);
            log.note("gate_state", format!("{:?}", gate_state()).as_str());
        });
        queue.drain(..).collect::<Vec<Vec<char>>>()
    };
    for cmd in drained {
        crate::shell::commands::handle_command_vec_with_meta(
            &cmd,
            true,
            0,
            crate::DISPATCH_SOURCE_DEFERRED,
        );
    }
}

pub(crate) fn enqueue_enter_backlog_command(cmd: &[char], meta: ShellSubmitMeta) {
    let owned: Vec<char> = cmd.to_vec();
    let mut queue = ENTER_BACKLOG_QUEUE.lock();
    if queue.len() >= MAX_DEFERRED_COMMANDS {
        queue.pop_front();
    }
    queue.push_back(EnterBacklogEntry {
        line: owned,
        line_seq: meta.line_seq,
        gate_unlocked: meta.gate_unlocked,
        bootstrap_phase: meta.bootstrap_phase,
        bootstrap_pending: meta.bootstrap_pending,
        pending_seq: meta.pending_seq,
        deferred_len: meta.deferred_len,
        queue_len_at_enqueue: meta.enter_backlog_len,
        tsc_enter: meta.tsc_enter,
        key_backlog: meta.key_backlog,
        ring_read: meta.ring_read,
        ring_write: meta.ring_write,
        ring_bound: meta.ring_bound,
    });
    let queued = queue.len();
    serial_println!(
        "[SHELL] backlog command deferred queued={} limit={} seq={} gate={} phase={} pending={}",
        queued,
        MAX_DEFERRED_COMMANDS,
        meta.line_seq,
        meta.gate_unlocked as u8,
        storage_bootstrap_phase_label(meta.bootstrap_phase),
        meta.bootstrap_pending as u8
    );
    if crate::SHELL_TRACE_ENABLED && !cmd.is_empty() {
        serial_println!(
            "[FSDBG] enter backlog text seq={} len={} gate={} text=\"{}\"",
            meta.line_seq,
            cmd.len(),
            meta.gate_unlocked as u8,
            shell_queue_snapshot_text(cmd)
        );
    }
    shell_storage_log("shell_enter_backlog_queue", |log| {
        log.dec("queued", queued as u64);
        log.dec("line_seq", meta.line_seq);
        log.phase(storage_bootstrap_phase_label(meta.bootstrap_phase));
        log.seq(meta.pending_seq);
        log.bool_flag("gate_unlocked", meta.gate_unlocked);
        log.bool_flag("bootstrap_pending", meta.bootstrap_pending);
        log.dec("deferred_len", meta.deferred_len as u64);
        log.dec("enter_len", meta.enter_backlog_len as u64);
        log.dec("key_backlog", meta.key_backlog as u64);
        log.hex("ring_read", meta.ring_read as u64);
        log.hex("ring_write", meta.ring_write as u64);
        log.bool_flag("ring_bound", meta.ring_bound);
    });
}

pub(crate) fn replay_enter_backlog_commands(label: &str) {
    {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        if queue.is_empty() {
            return;
        }
    }
    let snapshot_label = format!("replay-enter-{label}");
    log_enter_backlog_queue_snapshot(&snapshot_label);
    let drained = {
        let mut queue = ENTER_BACKLOG_QUEUE.lock();
        queue.drain(..).collect::<Vec<EnterBacklogEntry>>()
    };
    serial_println!(
        "[SHELL] replaying backlog commands count={} label={}",
        drained.len(),
        label
    );
    shell_storage_log("shell_enter_backlog_replay", |log| {
        log.note("label", label);
        log.dec("count", drained.len() as u64);
    });
    for entry in drained {
        shell_storage_log("shell_enter_backlog_dispatch", |log| {
            log.note("label", label);
            log.dec("line_seq", entry.line_seq);
            log.phase(storage_bootstrap_phase_label(entry.bootstrap_phase));
            log.seq(entry.pending_seq);
            log.bool_flag("gate_unlocked", entry.gate_unlocked);
            log.bool_flag("bootstrap_pending", entry.bootstrap_pending);
        });
        if crate::SHELL_TRACE_ENABLED && !entry.line.is_empty() {
            serial_println!(
                "[FSDBG] enter backlog replay seq={} len={} text=\"{}\"",
                entry.line_seq,
                entry.line.len(),
                shell_queue_snapshot_text(&entry.line)
            );
        }
        crate::shell::commands::handle_command_vec_with_meta(
            &entry.line,
            false,
            entry.line_seq,
            crate::DISPATCH_SOURCE_BACKLOG,
        );
    }
}

pub(crate) fn drive_enter_backlog_commands(label: &str) {
    let queue_len = {
        let queue = ENTER_BACKLOG_QUEUE.lock();
        queue.len()
    };
    if queue_len == 0 {
        ENTER_BACKLOG_FORCE_COUNTER.store(0, AtomicOrdering::Release);
        return;
    }
    log_shell_input_state(label);
    if enter_backlog_bypass_enabled() {
        shell_storage_log("shell_enter_backlog_drive", |log| {
            log.note("label", label);
            log.dec("queue_len", queue_len as u64);
            log.bool_flag("enter_bypass", true);
        });
        ENTER_BACKLOG_FORCE_COUNTER.store(0, AtomicOrdering::Release);
        replay_enter_backlog_commands(label);
        return;
    }
    let gate_unlocked = gate_is_open();
    let backlog_now = drivers::keyboard::ring_backlog_len();
    if backlog_now <= ENTER_BACKLOG_LIMIT {
        ENTER_BACKLOG_FORCE_COUNTER.store(0, AtomicOrdering::Release);
        replay_enter_backlog_commands(label);
        return;
    }
    let logged_backlog = drivers::keyboard::ring_backlog_len_labeled("enter_blocked");
    shell_storage_log("shell_enter_backlog_blocked", |log| {
        log.note("label", label);
        log.dec("queue_len", queue_len as u64);
        log.dec("backlog", logged_backlog as u64);
        log.dec("limit", ENTER_BACKLOG_LIMIT as u64);
        log.bool_flag("gate_unlocked", gate_unlocked);
    });
    if !gate_unlocked {
        ENTER_BACKLOG_FORCE_COUNTER.store(0, AtomicOrdering::Release);
        return;
    }
    let force = ENTER_BACKLOG_FORCE_COUNTER.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if force >= ENTER_BACKLOG_FORCE_THRESHOLD {
        shell_storage_log("shell_enter_backlog_force", |log| {
            log.note("label", label);
            log.dec("queue_len", queue_len as u64);
            log.dec("backlog", logged_backlog as u64);
            log.dec("limit", ENTER_BACKLOG_LIMIT as u64);
            log.dec("force_iters", force);
        });
        ENTER_BACKLOG_FORCE_COUNTER.store(0, AtomicOrdering::Release);
        replay_enter_backlog_commands(label);
    }
}

pub(crate) fn log_shell_command_gate_state(label: &str) {
    if !crate::SHELL_TRACE_ENABLED {
        let _ = label;
        return;
    }
    let unlocked = gate_is_open();
    let pending = crate::storage_bootstrap_flag();
    let queue_len = DEFERRED_COMMAND_QUEUE.lock().len();
    let orch_state = orchestrator::orchestrator_state();
    let orch_failure = orchestrator::orchestrator_failure_stage();
    match orch_failure {
        Some(stage) => {
            serial_println!(
                "[FSDBG] shell cmd gate state label={} gate_state={:?} bootstrap_pending={} queue_len={} orch_state={} failure={}",
                label,
                unlocked,
                pending as u8,
                queue_len,
                orch_state.label(),
                stage.label()
            );
        }
        None => {
            serial_println!(
                "[FSDBG] shell cmd gate state label={} gate_state={:?} bootstrap_pending={} queue_len={} orch_state={}",
                label,
                unlocked,
                pending as u8,
                queue_len,
                orch_state.label()
            );
        }
    };
    shell_storage_log("shell_gate_state", |log| {
        log.note("label", label);
        log.bool_flag("unlocked", unlocked);
        log.bool_flag("bootstrap_pending", pending);
        log.dec("queue_len", queue_len as u64);
        log.note("orch_state", orch_state.label());
        if let Some(stage) = orch_failure {
            log.note("orch_failure_stage", stage.label());
        }
    });
}
