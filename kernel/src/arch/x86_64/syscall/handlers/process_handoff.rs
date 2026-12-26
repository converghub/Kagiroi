/// sys_getpid システムコール実装（Linux互換の最小）
pub(super) fn sys_getpid(_: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    crate::proc::current_pid().unwrap_or(0) as usize
}

/// sys_exit システムコール実装
pub(super) fn sys_exit(status: usize, _: usize, _: usize, _: usize, _: usize, _: usize) -> usize {
    serial_println!("[INFO] User process exited with status {}", status);
    let Some(source_pid) = crate::proc::current_pid() else {
        crate::serial_println!("[SCHED][HANDOFF] sys_exit without exact current generation; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };

    // If a resume point is set, switch to it (shell).  The resume root is
    // validated and pinned before the source generation becomes releasable.
    let log_resume = handoff_log_should_emit(HandoffLogKind::Resume, 0);
    let Some(resume) = get_resume_context() else {
        serial_println!("[RESUME] coherent context not available");
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };
    let entry = resume.entry;
    let mut stack = resume.stack;
    // IFフラグ状態を復帰前に記録（1回のみ）
    if log_resume {
        use x86_64::registers::rflags;
        let rf = rflags::read();
        serial_println!("[RESUME] RFLAGS before resume: {:?}", rf);
    }
    // SysV AMD64: function entry expects RSP % 16 == 8 (as if via CALL)
    if stack != 0 {
        let s = (stack & !0xF) as u64;
        stack = s.saturating_sub(8);
    }
    let target_pid = resume.target.pid;
    if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(target_pid) {
        crate::serial_println!(
            "[SCHED][HANDOFF] sys_exit target ProcMem generation invalid pid={}; halt",
            target_pid
        );
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    }
    let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA;
    let Ok(retirement) =
        crate::arch::x86_64::execution::prepare_current_execution_retirement_v1(source_pid)
    else {
        crate::serial_println!(
            "[SCHED][HANDOFF] sys_exit source retirement prepare failed pid={}; halt",
            source_pid
        );
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };
    let Ok(prepared) = crate::arch::x86_64::execution::prepare_current_publication_exact_v1(
        Some(source_pid),
        resume.target,
    ) else {
        crate::serial_println!(
            "[SCHED][HANDOFF] sys_exit target publication prepare failed source={} target={}; halt",
            source_pid,
            target_pid
        );
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };
    let Some(publish_exit) = crate::proc::exit_completion::prepare_x86_exit_status(
        source_pid,
        status as i32,
        retirement,
    ) else {
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };
    if !resume.revalidate() {
        crate::serial_println!("[SCHED][HANDOFF] sys_exit resume claim drifted; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    }
    crate::arch::x86_64::idt::init_idt();
    let Ok(_publication) = prepared.commit_for_no_return() else {
        crate::serial_println!(
            "[SCHED][HANDOFF] sys_exit target publication commit failed source={} target={}; halt",
            source_pid,
            target_pid
        );
        handoff_halt(crate::stop::SyscallStopReason::X86ExitHandoff);
    };
    publish_exit();

    // The exact source generation is now permanently non-publishable. Its
    // resources intentionally remain as a zombie until the composed,
    // failure-free TerminalCommit executor owns teardown and Proc release.
    update_proc_control_exit(source_pid, status as i32);
    crate::sched::hint::clear_pid(source_pid);
    crate::sched::hint::clear_pid(target_pid);
    crate::sched::clear_pid_stats(source_pid);

    unsafe {
        if log_resume {
            use x86_64::registers::rflags;
            let rf = rflags::read();
            let cr8_now: u64;
            core::arch::asm!("mov {}, cr8", out(reg) cr8_now);
            serial_println!(
                "[RESUME] RFLAGS before no-return iret: {:?} CR8(TPR)={:#x}",
                rf,
                cr8_now
            );
            serial_println!(
                "[RESUME] jumping to entry=0x{:x} stack=0x{:x}",
                entry,
                stack
            );
        }
        crate::arch::x86_64::usermode::switch_to_user_mode(
            x86_64::VirtAddr::new_truncate(entry),
            x86_64::VirtAddr::new_truncate(stack),
            bootinfo_uva,
        );
    }
}

pub(super) fn sys_get_scancode(
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use core::sync::atomic::{AtomicUsize, Ordering};
    static LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
    let sc = crate::drivers::keyboard::get_scancode();
    if LOG_COUNT.fetch_add(1, Ordering::Relaxed) < 16 {
        crate::serial_println!("[IRQ] sys_get_scancode -> 0x{:02x}", sc);
    }
    sc as usize
}

// ---- Minimal time-slice: run-for-next-tick implementation (deferred, per-core) ----
use crate::arch::x86_64::cpu::MAX_CORE;
pub(crate) static SYSCALL_TF_PTR: [AtomicU64; MAX_CORE] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; MAX_CORE]
};
pub(crate) static HANDOFF_PID: [core::sync::atomic::AtomicU32; MAX_CORE] = {
    const Z: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    [Z; MAX_CORE]
};
pub(crate) static HANDOFF_PARENT_PID: [core::sync::atomic::AtomicU32; MAX_CORE] = {
    const Z: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    [Z; MAX_CORE]
};

pub(crate) static HANDOFF_ARMED: [core::sync::atomic::AtomicBool; MAX_CORE] = {
    const F: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    [F; MAX_CORE]
};
pub(crate) static HANDOFF_RESUME_REQ: [core::sync::atomic::AtomicBool; MAX_CORE] = {
    const F: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    [F; MAX_CORE]
};
// 量子（残りtick）。0で親復帰要求を立てる。
pub(crate) static HANDOFF_TICKS: [core::sync::atomic::AtomicU32; MAX_CORE] = {
    const Z: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    [Z; MAX_CORE]
};
// 壁時計ベースの安全タイムアウト（ターゲットがブロックしても減算する）
pub(crate) static HANDOFF_WALL: [core::sync::atomic::AtomicU32; MAX_CORE] = {
    const Z: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    [Z; MAX_CORE]
};
static HANDOFF_RATE_WINDOW_TICK: [AtomicU64; MAX_CORE] = {
    const Z: AtomicU64 = AtomicU64::new(0);
    [Z; MAX_CORE]
};
static HANDOFF_RATE_COUNT: [AtomicU32; MAX_CORE] = {
    const Z: AtomicU32 = AtomicU32::new(0);
    [Z; MAX_CORE]
};

#[derive(Clone, Copy, Debug, Default)]
pub struct HandoffDebugSnapshot {
    pub armed: bool,
    pub resume_requested: bool,
    pub target_pid: u32,
    pub parent_pid: u32,
    pub pending_ticks: u32,
    pub wall_timeout: u32,
}

pub fn handoff_debug_snapshot(core_id: usize) -> HandoffDebugSnapshot {
    use core::sync::atomic::Ordering;

    let Some(idx) = (core_id < MAX_CORE).then_some(core_id) else {
        return HandoffDebugSnapshot::default();
    };
    HandoffDebugSnapshot {
        armed: HANDOFF_ARMED[idx].load(Ordering::Acquire),
        resume_requested: HANDOFF_RESUME_REQ[idx].load(Ordering::Acquire),
        target_pid: HANDOFF_PID[idx].load(Ordering::Acquire),
        parent_pid: HANDOFF_PARENT_PID[idx].load(Ordering::Acquire),
        pending_ticks: HANDOFF_TICKS[idx].load(Ordering::Acquire),
        wall_timeout: HANDOFF_WALL[idx].load(Ordering::Acquire),
    }
}

pub(crate) static QUANTUM_PREEMPT_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static SCHED_TICK_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static USER_PAGE_FAULT_COUNT: AtomicU64 = AtomicU64::new(0);
pub(crate) static LAST_USER_PAGE_FAULT_ADDR: AtomicU64 = AtomicU64::new(0);
pub(crate) static LAST_USER_PAGE_FAULT_CODE: AtomicU32 = AtomicU32::new(0);
pub(crate) static LAST_USER_PAGE_FAULT_PID: AtomicU32 = AtomicU32::new(0);

// x86_64 retains the legacy scalar event until its PID-generation teardown
// joins the typed owner lifetime. It is not advertised as QUERY/ACK V1.
static PREEMPTED_PID: [core::sync::atomic::AtomicU32; MAX_CORE] = {
    const Z: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    [Z; MAX_CORE]
};

const HANDOFF_LOG_BURST: u32 = 4;
const HANDOFF_LOG_INTERVAL: u32 = 64;

struct HandoffLogState {
    last_key: AtomicU64,
    counter: AtomicU32,
}

impl HandoffLogState {
    const fn new() -> Self {
        Self {
            last_key: AtomicU64::new(u64::MAX),
            counter: AtomicU32::new(0),
        }
    }

    fn should_emit(&self, key: u64) -> bool {
        use core::sync::atomic::Ordering;
        let prev = self.last_key.load(Ordering::Relaxed);
        if prev != key {
            self.last_key.store(key, Ordering::Relaxed);
            self.counter.store(0, Ordering::Relaxed);
            return true;
        }
        let n = self.counter.fetch_add(1, Ordering::Relaxed);
        if n < HANDOFF_LOG_BURST || (n % HANDOFF_LOG_INTERVAL == 0) {
            true
        } else {
            false
        }
    }
}

pub(crate) enum HandoffLogKind {
    Armed,
    Preempt,
    Doorbell,
    Resume,
    Seal,
}

static HANDOFF_LOG_ARM: HandoffLogState = HandoffLogState::new();
static HANDOFF_LOG_PREEMPT: HandoffLogState = HandoffLogState::new();
static HANDOFF_LOG_DOORBELL: HandoffLogState = HandoffLogState::new();
static HANDOFF_LOG_RESUME: HandoffLogState = HandoffLogState::new();
static HANDOFF_LOG_SEAL: HandoffLogState = HandoffLogState::new();

pub(crate) fn handoff_log_should_emit(kind: HandoffLogKind, key: u64) -> bool {
    match kind {
        HandoffLogKind::Armed => HANDOFF_LOG_ARM.should_emit(key),
        HandoffLogKind::Preempt => HANDOFF_LOG_PREEMPT.should_emit(key),
        HandoffLogKind::Doorbell => HANDOFF_LOG_DOORBELL.should_emit(key),
        HandoffLogKind::Resume => HANDOFF_LOG_RESUME.should_emit(key),
        HandoffLogKind::Seal => HANDOFF_LOG_SEAL.should_emit(key),
    }
}

/// デフォルト量子が尽きた際に親スケジューラへ復帰要求を送る。
/// 既に handoff が武装済み、あるいは復帰要求が pending の場合は何もしない。
pub(crate) fn request_quantum_expired(core: usize, pid: u32) -> bool {
    use core::sync::atomic::Ordering;
    if core >= MAX_CORE {
        return false;
    }
    let idx = core;

    HANDOFF_ARMED[idx].store(true, Ordering::Release);
    HANDOFF_PID[idx].store(pid, Ordering::Release);
    HANDOFF_TICKS[idx].store(0, Ordering::Release);
    HANDOFF_WALL[idx].store(0, Ordering::Release);
    HANDOFF_RESUME_REQ[idx].store(true, Ordering::Release);
    PREEMPTED_PID[idx].store(pid, Ordering::Release);
    QUANTUM_PREEMPT_COUNT.fetch_add(1, AtomicOrdering::Relaxed);

    let snapshot = handoff_debug_snapshot(core);
    crate::serial_println!(
        "[SCHED][HANDOFF] quantum expired core={} pid={} armed={} resume_req={} target={} parent={} ticks={}",
        core,
        pid,
        snapshot.armed,
        snapshot.resume_requested,
        snapshot.target_pid,
        snapshot.parent_pid,
        snapshot.pending_ticks
    );

    lapic::self_ipi(InterruptIndex::Doorbell.as_u8());
    true
}

pub(super) fn sys_sched_fetch_preempted(
    core_id: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use core::sync::atomic::Ordering;
    if core_id >= MAX_CORE {
        return (-abi::errno::EINVAL) as usize;
    }
    PREEMPTED_PID[core_id].swap(0, Ordering::AcqRel) as usize
}

/// 親ユーザ空間へ復帰する共通処理（never returns）。
/// - Doorbell ISR からも、syscall 安全地点からも利用可能。
/// - CR3/GS/IDT の再整合を保守的に行い、既存のユーザ切替ヘルパに移譲する。
pub(crate) fn resume_parent_common() -> ! {
    let log_resume = handoff_log_should_emit(HandoffLogKind::Resume, 1);
    // 1) 事前に保存された復帰文脈を取得
    let Some(resume) = get_resume_context() else {
        crate::serial_println!("[SCHED][HANDOFF] coherent resume context unavailable; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
    };
    let entry = resume.entry;
    let mut stack = resume.stack;
    let resume_cr3 = resume.target.root;
    let core_before = crate::arch::x86_64::cpu::current_core_id();
    let Some(current_pid_before) = crate::proc::current_pid_for_core(core_before) else {
        crate::serial_println!("[SCHED][HANDOFF] resume without exact current generation; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
    };
    crate::serial_println!(
        "[SCHED][HANDOFF][resume] core={} current_pid={} entry=0x{:x} stack=0x{:x} cr3=0x{:x}",
        core_before,
        current_pid_before,
        entry,
        stack,
        resume_cr3
    );
    let handoff_snapshot = handoff_debug_snapshot(core_before);
    crate::serial_println!(
        "[STORAGELOG][component=kernel] event=sched_handoff_resume core={} current_pid={} entry=0x{:x} stack=0x{:x} handoff_target={} handoff_parent={} handoff_armed={} handoff_resume_req={} handoff_ticks={}",
        core_before,
        current_pid_before,
        entry,
        stack,
        handoff_snapshot.target_pid,
        handoff_snapshot.parent_pid,
        handoff_snapshot.armed as u8,
        handoff_snapshot.resume_requested as u8,
        handoff_snapshot.pending_ticks
    );
    crate::arch::x86_64::syscall::HANDOFF_WALL[core_before]
        .store(0, core::sync::atomic::Ordering::Release);
    if entry == 0 || stack == 0 || resume_cr3 == 0 {
        crate::serial_println!("[SCHED][HANDOFF] missing resume context; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
    }
    // 2) 16B整列 + スラック8B
    stack = ((stack & !0xF) as u64).saturating_sub(8) as u64;
    let parent_pid = resume.target.pid;
    if !crate::memory::proc_mem::published_heap_identity_is_exact_v1(parent_pid) {
        crate::serial_println!(
            "[SCHED][HANDOFF] parent ProcMem generation invalid pid={}; halt",
            parent_pid
        );
        handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
    }
    let bootinfo_uva = crate::arch::x86_64::usermode::BOOTINFO_UVA;
    let Ok(prepared) = crate::arch::x86_64::execution::prepare_current_publication_exact_v1(
        Some(current_pid_before),
        resume.target,
    ) else {
        crate::serial_println!("[SCHED][HANDOFF] parent publication prepare failed; halt");
        handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
    };
    unsafe {
        // 3) per-CPU GS ベースを復元（親のSYSCALL経路の健全性）
        use crate::arch::x86_64::cpu::{GS_DATA, current_core_id};
        use crate::arch::x86_64::msr::{IA32_GS_BASE, IA32_KERNEL_GS_BASE, wrmsr};
        let core = current_core_id();
        let k_gs_base = &GS_DATA[core] as *const _ as u64;
        wrmsr(IA32_KERNEL_GS_BASE, k_gs_base);
        wrmsr(IA32_GS_BASE, 0);
        // 4) IDT を保守的に再ロード（CR3切替の影響を避ける）
        crate::arch::x86_64::idt::init_idt();
        // 5) IRQ優先度（TPR）を解放（安全側）
        core::arch::asm!(
            "xor rax, rax",
            "mov cr8, rax",
            out("rax") _,
            options(nostack, preserves_flags)
        );
        if !resume.revalidate() {
            crate::serial_println!("[SCHED][HANDOFF] parent resume claim drifted; halt");
            handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
        }
        let Ok(_publication) = prepared.commit_for_no_return() else {
            crate::serial_println!("[SCHED][HANDOFF] parent publication commit failed; halt");
            handoff_halt(crate::stop::SyscallStopReason::X86ResumeParent);
        };
        if log_resume {
            use x86_64::registers::rflags;
            let rf = rflags::read();
            let cr8_now: u64;
            core::arch::asm!("mov {}, cr8", out(reg) cr8_now);
            crate::serial_println!(
                "[RESUME][handoff] RFLAGS before no-return iret: {:?} CR8(TPR)={:#x}",
                rf,
                cr8_now
            );
        }
        // 7) 既存のユーザ切替ヘルパで戻る（iretq）
        crate::serial_println!(
            "[SCHED][HANDOFF][resume] switch_to_user_mode entry=0x{:x} stack=0x{:x}",
            entry,
            stack
        );
        crate::arch::x86_64::usermode::switch_to_user_mode(
            x86_64::VirtAddr::new_truncate(entry),
            x86_64::VirtAddr::new_truncate(stack),
            bootinfo_uva,
        );
    }
}

pub(super) fn sys_exo_sched_handoff(
    pid: usize,
    quantum: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    let core = crate::arch::x86_64::cpu::current_core_id();
    let pid32 = pid as u32;
    if pid32 == 0 {
        return (-EINVAL) as usize;
    }
    if HANDOFF_ARMED[core].load(AtomicOrdering::Acquire) {
        return (-EBUSY) as usize;
    }
    if !crate::sched::config::pid_allowed_on_core(pid32, core) {
        return (-EBUSY) as usize;
    }
    if !crate::sched::reservation::can_run(pid32, core) {
        return (-EAGAIN) as usize;
    }
    // 実行エントリ未設定のプロセスには scheduler handoff を武装しない（0x7f70 PF 防止）
    {
        let tbl = crate::proc::PROC_TABLE.lock();
        if let Some(pe) = tbl.get_opt(pid32) {
            if pe.entry == 0 || pe.stack == 0 {
                crate::serial_println!(
                    "[SCHED][HANDOFF] deny pid={} entry=0x{:x} stack=0x{:x}",
                    pid32,
                    pe.entry,
                    pe.stack
                );
                return (-EPERM) as usize;
            }
        }
    }
    // calls/s レート制限
    {
        const HANDOFF_RATE_LIMIT: u32 = 2000;
        let hz = crate::sched::arch::tick_hz();
        let now_tick = crate::sched::arch::tick_count();
        let window = HANDOFF_RATE_WINDOW_TICK[core].load(AtomicOrdering::Acquire);
        if window == 0 || (hz != 0 && now_tick.saturating_sub(window) >= hz) {
            HANDOFF_RATE_WINDOW_TICK[core].store(now_tick, AtomicOrdering::Release);
            HANDOFF_RATE_COUNT[core].store(0, AtomicOrdering::Release);
        }
        let count = HANDOFF_RATE_COUNT[core].fetch_add(1, AtomicOrdering::AcqRel) + 1;
        if count > HANDOFF_RATE_LIMIT {
            return (-EAGAIN) as usize;
        }
    }
    let Some(parent_pid) = crate::proc::current_pid() else {
        return (-EPERM) as usize;
    };
    HANDOFF_PID[core].store(pid32, AtomicOrdering::Release);
    HANDOFF_PARENT_PID[core].store(parent_pid, AtomicOrdering::Release);
    HANDOFF_ARMED[core].store(true, AtomicOrdering::Release);
    HANDOFF_RESUME_REQ[core].store(false, AtomicOrdering::Release);
    // 最低1tickに丸めて設定（常識的な上限も設置）
    let q = if quantum == 0 {
        1
    } else {
        core::cmp::min(quantum, 1_000_000)
    } as u32;
    HANDOFF_TICKS[core].store(q, AtomicOrdering::Release);
    HANDOFF_WALL[core].store(q, AtomicOrdering::Release);
    if handoff_log_should_emit(HandoffLogKind::Armed, ((pid32 as u64) << 32) | (q as u64)) {
        crate::serial_println!(
            "[SCHED][HANDOFF] armed core={} pid={} q={}tick",
            core,
            pid32,
            q
        );
    }
    if crate::storage::storage_pid() == Some(pid32) {
        let snapshot = handoff_debug_snapshot(core);
        crate::serial_println!(
            "[SCHED][HANDOFF][arm] core={} target={} parent={} quantum={} armed={} resume_req={} ticks={}",
            core,
            pid32,
            parent_pid,
            q,
            snapshot.armed,
            snapshot.resume_requested,
            snapshot.pending_ticks
        );
    }
    crate::sched::perf::record_handoff();
    // jump to child (will not return); timer will only mark resume request now
    sys_exo_yield_to(pid, 0, 0, 0, 0, 0)
}

pub(super) fn sys_exo_telemetry(
    out_uva: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use core::mem::size_of;
    let required = size_of::<abi::TelemetryV1>();
    if out_uva == 0 || len < required {
        return usize::MAX;
    }

    let snapshot = abi::TelemetryV1 {
        version: 2,
        quantum_preempts: QUANTUM_PREEMPT_COUNT.load(AtomicOrdering::Relaxed),
        scheduler_ticks: SCHED_TICK_COUNT.load(AtomicOrdering::Relaxed),
        user_page_faults: USER_PAGE_FAULT_COUNT.load(AtomicOrdering::Relaxed),
        last_user_page_fault_addr: LAST_USER_PAGE_FAULT_ADDR.load(AtomicOrdering::Relaxed),
        last_user_page_fault_code: LAST_USER_PAGE_FAULT_CODE.load(AtomicOrdering::Relaxed),
        last_user_page_fault_pid: LAST_USER_PAGE_FAULT_PID.load(AtomicOrdering::Relaxed),
    };

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return usize::MAX,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);

    let bytes = unsafe {
        core::slice::from_raw_parts(&snapshot as *const abi::TelemetryV1 as *const u8, required)
    };

    copy_bytes_to_user(phys_off, out_uva, 0, bytes)
        .map(|()| 0)
        .unwrap_or(usize::MAX)
}

pub(super) fn sys_exo_abi_query(
    out_uva: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use abi::errno::EINVAL;
    use core::mem::size_of;
    use x86_64::VirtAddr;

    if out_uva == 0 {
        return (-EINVAL) as usize;
    }

    let feature_bits =
        abi::version::exo_abi_feature_words_for_arch(abi::version::EXO_ABI_ARCH_X86_64);
    let header_len =
        size_of::<abi::bootinfo::ExoAbiHeaderV1>() + feature_bits.len() * size_of::<u64>();
    if len < header_len {
        return (-EINVAL) as usize;
    }

    let header = abi::bootinfo::ExoAbiHeaderV1 {
        magic: abi::version::EXO_ABI_MAGIC,
        abi_major: abi::version::EXO_ABI_MAJOR,
        abi_minor: abi::version::EXO_ABI_MINOR,
        header_len: header_len as u16,
        arch_id: abi::version::EXO_ABI_ARCH_X86_64,
        endian: abi::version::EXO_ABI_ENDIAN_LE,
        ptr_width: abi::version::EXO_ABI_PTR_WIDTH_64,
        callconv: abi::version::EXO_ABI_CALLCONV_SYSV64,
        feature_bits_len: feature_bits.len() as u16,
        reserved0: 0,
        bootinfo_len: 0,
    };
    let header_bytes = unsafe {
        core::slice::from_raw_parts(
            (&header as *const abi::bootinfo::ExoAbiHeaderV1).cast::<u8>(),
            size_of::<abi::bootinfo::ExoAbiHeaderV1>(),
        )
    };
    let feature_bytes = unsafe {
        core::slice::from_raw_parts(
            feature_bits.as_ptr() as *const u8,
            feature_bits.len() * size_of::<u64>(),
        )
    };

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return usize::MAX,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    if copy_bytes_to_user(phys_off, out_uva, 0, header_bytes).is_err() {
        return usize::MAX;
    }
    if copy_bytes_to_user(phys_off, out_uva, header_bytes.len(), feature_bytes).is_err() {
        return usize::MAX;
    }
    0
}

pub(super) fn sys_exo_namespace_query(
    pid: usize,
    out_uva: usize,
    len: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    use core::mem::size_of;

    let required = size_of::<abi::namespace::NamespaceConfig>();
    if out_uva == 0 || len < required {
        return (-EINVAL) as usize;
    }

    let boot_info = match crate::BOOT_INFO.get() {
        Some(info) => info,
        None => return (-EINVAL) as usize,
    };
    let phys_off = VirtAddr::new(boot_info.physical_memory_offset);
    match crate::namespace::query_config_to_user_v1(
        pid as u64,
        crate::proc::current_pid(),
        |info| {
            let bytes = unsafe {
                core::slice::from_raw_parts(
                    info as *const abi::namespace::NamespaceConfig as *const u8,
                    required,
                )
            };
            copy_bytes_to_user(phys_off, out_uva, 0, bytes).map_err(|_| ())
        },
    ) {
        Ok(()) => 0,
        Err(error) => error.syscall_status() as usize,
    }
}

fn copy_bytes_to_user(
    phys_off: VirtAddr,
    dst_uva: usize,
    offset: usize,
    bytes: &[u8],
) -> Result<(), ()> {
    let (root, _) = x86_64::registers::control::Cr3::read();
    crate::arch::x86_64::paging::copy_bytes_to_user_at_checked(
        root.start_address(),
        phys_off,
        dst_uva,
        offset,
        bytes,
    )
}

/// A handoff that cannot reach any coherent execution stops this core.
#[track_caller]
fn handoff_halt(reason: crate::stop::SyscallStopReason) -> ! {
    crate::stop::kernel_stop(abi::stop_record::StopClass::Invariant, reason, &[])
}

pub(super) fn sys_exo_random_bytes_v1(
    dst: usize,
    len: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> usize {
    let Some(len) = abi::syscall::random_bytes_len_v1(len, [a2, a3, a4, a5]) else {
        return (-abi::errno::EINVAL) as usize;
    };
    let Some(boot) = crate::BOOT_INFO.get() else {
        return (-abi::errno::ENODEV) as usize;
    };
    let Some(rng) = x86_64::instructions::random::RdRand::new() else {
        return (-abi::errno::ENODEV) as usize;
    };
    let mut sample = [0; abi::syscall::RANDOM_BYTES_MAX_V1];
    let output = &mut sample[..len];
    let result = (|| {
        for chunk in output.chunks_mut(8) {
            let word = (0..10)
                .find_map(|_| rng.get_u64())
                .ok_or(-abi::errno::EAGAIN)?;
            chunk.copy_from_slice(&word.to_ne_bytes()[..chunk.len()]);
        }
        copy_bytes_to_user(VirtAddr::new(boot.physical_memory_offset), dst, 0, output)
            .map_err(|_| -abi::errno::EFAULT)?;
        Ok(len as isize)
    })();
    for byte in output {
        unsafe {
            core::ptr::write_volatile(byte, 0);
        }
    }
    result.unwrap_or_else(|errno: isize| errno) as usize
}
