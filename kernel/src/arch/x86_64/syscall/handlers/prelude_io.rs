// システムコール処理モジュール
use super::table::{SYSCALL_TABLE, syscall_nr};
use crate::arch::x86_64::cpu::{GS_DATA, current_core_id};
use crate::arch::x86_64::gdt::get_user_segments;
use crate::arch::x86_64::interrupts::{InterruptIndex, PIC_1_OFFSET};
use crate::arch::x86_64::lapic;
use crate::arch::x86_64::msr::{
    EFER_NXE, EFER_SCE, IA32_EFER, IA32_FMASK, IA32_GS_BASE, IA32_KERNEL_GS_BASE, IA32_LSTAR,
    IA32_STAR, rdmsr, wrmsr,
};
use crate::arch::x86_64::trapframe::TrapFrame;
use crate::exo::map_trace;
use crate::memory::proc_mem;
use crate::serial_println;
use crate::storage;
use alloc::vec::Vec;
// Trace macro used throughout this module: expands to nothing.
macro_rules! trace {
    ($($arg:tt)*) => {};
}
use abi::errno::{EACCES, EAGAIN, EBUSY, EINVAL, ENOENT, ENOMEM, EPERM, ESRCH};
use abi::reclaim::{ExoReclaimReleaseV1, ExoReclaimRequestV1};
use abi::sched::{ProcSchedAffinityV1, ProcSchedConfigV1};
use core::sync::atomic::{
    AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering as AtomicOrdering,
};
use x86_64::structures::paging::PageTableFlags;
use x86_64::{PhysAddr, VirtAddr};

mod storage_sys;
pub(super) use storage_sys::{
    sys_storage_dma_attach, sys_storage_get_pid, sys_storage_namespace_grant,
    sys_storage_wait_resume_share,
};
// フォールバック用の小さなカーネルスタック（万一 GS データ未初期化時の保険）
#[unsafe(no_mangle)]
static mut SYSCALL_FALLBACK_STACK: [u8; 4096] = [0; 4096];

/// Linux 互換エラーコード: システムコール未実装 (-ENOSYS)
const ENOSYS: isize = 38;
const PROC_CONTROL_UVA: u64 = 0x0000_6FFF_6000_1000;
const PROC_CONTROL_MAGIC: u32 = 0x5052_4354; // "PRCT"
const PROC_CONTROL_VERSION: u32 = 1;
const PROC_CONTROL_FLAG_EXITED: u32 = 1 << 0;
const RIGHT_W: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct ProcControlPageV1 {
    magic: u32,
    version: u32,
    flags: u32,
    reserved0: u32,
    pid: u32,
    exit_status: i32,
    exit_seq: u32,
    reserved1: u32,
    doorbell_res_id: u32,
    doorbell_rights: u32,
    doorbell_mac: u64,
    reserved2: [u8; 32],
}

fn copy_from_parent_uva(
    parent_cr3: PhysAddr,
    phys_off: VirtAddr,
    src_uva: usize,
    dst: &mut [u8],
) -> Result<(), ()> {
    crate::arch::x86_64::paging::copy_bytes_from_user_at_checked(
        parent_cr3, phys_off, src_uva, 0, dst,
    )
}

static PROC_STATS_LOGGED: AtomicBool = AtomicBool::new(false);
static PROC_STATS_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const PROC_STATS_LOG_INTERVAL: usize = 256;
// Rootless マップ許可ウィンドウ（DisplayOS の一時領域に限定）
// 拡張: displayosのフレームバッファアクセス範囲を含む
const ROOTLESS_WINDOW_BASE: u64 = 0x0000_0000_6FFF_0000u64;
// PF デモ領域 (0x7000_0000_0000..0x7000_0040_0000) まで rootless マップを許可する
const ROOTLESS_WINDOW_LEN: u64 = 0x6FFF_9041_0000u64;
#[inline(always)]
fn is_in_rootless_window(vaddr: u64) -> bool {
    vaddr >= ROOTLESS_WINDOW_BASE && vaddr < (ROOTLESS_WINDOW_BASE + ROOTLESS_WINDOW_LEN)
}

/// システムコール初期化関数
pub unsafe fn init_syscall() {
    unsafe {
        init_syscall_inner(true);
    }
}

pub unsafe fn init_syscall_ap() {
    unsafe {
        init_syscall_inner(false);
    }
}

unsafe fn init_syscall_inner(verbose: bool) {
    unsafe {
        // 現在コア ID を取得し、自分用 GS_DATA を初期化
        let core_id = current_core_id();
        let kernel_stack_top = crate::arch::x86_64::gdt::kernel_stack_top_for_core(core_id);
        GS_DATA[core_id].kernel_stack = kernel_stack_top.as_u64();

        // GS ベースの設定
        let gs_base = &GS_DATA[core_id] as *const _ as u64;
        wrmsr(IA32_KERNEL_GS_BASE, gs_base);
        wrmsr(IA32_GS_BASE, 0);

        if verbose {
            serial_println!("[DEBUG] Kernel GS base set to: 0x{:x}", gs_base);
            serial_println!("[DEBUG] User GS base set to: 0x0");
        }

        // セグメントレジスタの初期化
        core::arch::asm!(
            "xor {ax:x}, {ax:x}",
            "mov ds, {ax:x}",
            "mov es, {ax:x}",
            "mov fs, {ax:x}",
            "mov gs, {ax:x}",
            ax = out(reg) _,
        );

        // EFER: SYSCALL/SYSRET を有効化し、NXE もオンにして NX フラグを有効化
        let mut efer = rdmsr(IA32_EFER);
        efer |= EFER_SCE;
        efer |= EFER_NXE;
        wrmsr(IA32_EFER, efer);

        // STAR MSR の設定
        let (user_cs, _) = get_user_segments(); // user_cs のみを使用
        let kernel_cs = 0x08u64;
        // STAR MSR: [63:48] = (user_cs - 16), [47:32] = kernel_cs
        // sysretq 時に CS = ((STAR >> 48) + 16), SS = ((STAR >> 48) + 8) となる
        let star_val = (((user_cs.0 as u64) - 16) << 48) | (kernel_cs << 32);
        wrmsr(IA32_STAR, star_val);
        if verbose {
            serial_println!(
                "[DEBUG] STAR MSR setup: user_cs=0x{:x}, kernel_cs=0x{:x}, star_val={:#x}",
                user_cs.0,
                kernel_cs,
                star_val
            );
        }

        // syscall_entry の仮想アドレスを LSTAR に設定
        let syscall_vaddr = VirtAddr::new_truncate(syscall_entry as *const () as u64);
        if let Some(phys_addr) = crate::arch::x86_64::paging::translate_addr(
            syscall_vaddr,
            VirtAddr::new(crate::BOOT_INFO.get().unwrap().physical_memory_offset),
        ) {
            serial_println!(
                "[DEBUG] syscall_entry: virt=0x{:x} phys=0x{:x}",
                syscall_vaddr.as_u64(),
                phys_addr.as_u64()
            );
            wrmsr(IA32_LSTAR, syscall_vaddr.as_u64());
            if verbose {
                serial_println!("[DEBUG] LSTAR MSR set to 0x{:x}", syscall_vaddr.as_u64());
            }
        } else {
            serial_println!(
                "[ERROR] Failed to translate syscall_entry address 0x{:x}",
                syscall_vaddr.as_u64()
            );
            panic!("Invalid syscall_entry address");
        }

        // FMASK MSR の設定 (IF bit9を除外してsyscall中でも割り込み有効)
        wrmsr(
            IA32_FMASK,
            (1 << 16) | (1 << 17) | (1 << 18) | (1 << 19) | (1 << 20) | (1 << 21),
        );

        if verbose {
            serial_println!("[DEBUG] Syscall initialization complete");
        }
    }
}

/// システムコール命令のエントリポイント
#[unsafe(naked)]
pub extern "C" fn syscall_entry() -> ! {
    core::arch::naked_asm!(
        // 1) swapgs + ユーザスタック保存 + カーネルスタックへ切替
        "swapgs",
        "mov gs:[8], rsp",
        "mov rsp, gs:[0]",
        "test rsp, rsp",
        "jnz 2f",
        "lea rsp, [rip + {fb} + 4096]",
        "2:",
        // SysV ABI RedZone (128B)
        "sub rsp, 128",
        // SysV ABI: keep 16-byte alignment at callee entry.
        // After this padding, the TrapFrame build keeps (rsp % 16 == 8) before `call`.
        "sub rsp, 8",

        // 2) 異常防御: 戻り先 RIP が NULL の場合は停止
        "test rcx, rcx",
        "jnz 3f",
        "mov rdi, rcx",
        "call {bad_ret}",
        "3:",

        // 4) TrapFrame をカーネルスタック上に構築（iretq frame + GPRs）
        // 戻り時は iretq で同一 RIP/RSP へ復帰する。
        // - iretq frame: RIP, CS, RFLAGS, RSP, SS
        // - GPRs: rbp,r15..rax（最後に push rax で tf 先頭=rax）
        "or r11, 0x200",         // IF=1（従来互換）
        "push 0x1b",             // SS = user data (RPL=3)
        "push qword ptr gs:[8]", // RSP = user stack
        "push r11",              // RFLAGS
        "push 0x23",             // CS = user code (RPL=3)
        "push rcx",              // RIP = user return

        "push rbp",
        "push r15",
        "push r14",
        "push r13",
        "push r12",
        "push r11",
        "push r10",
        "push r9",
        "push r8",
        "push rdi",
        "push rsi",
        "push rdx",
        "push rcx",
        "push rbx",
        "push rax",

        // 5) user RSP が kernel 領域を指していないことを軽量チェック
        // (TrapFrame 構築後に行い、ユーザレジスタを破壊しない)
        "mov rdx, [rsp + 144]", // tf.rsp
        "bt rdx, 47",
        "jnc 5f",
        "ud2",
        "5:",

        // 6) Rust 側へ TrapFrame* を渡して syscall を処理
        "mov rdi, rsp",
        "call {do_syscall_handler_tf}",

        // 7) 戻り先 TrapFrame に切替えて復帰（swapgs + iretq）
        // rax = *mut TrapFrame
        "mov rsp, rax",
        // Clear CR8 (APIC TPR) before returning to user
        "xor r10d, r10d",
        "mov cr8, r10",
        // Restore GPRs (pop order must mirror the pushes above)
        "pop rax",
        "pop rbx",
        "pop rcx",
        "pop rdx",
        "pop rsi",
        "pop rdi",
        "pop r8",
        "pop r9",
        "pop r10",
        "pop r11",
        "pop r12",
        "pop r13",
        "pop r14",
        "pop r15",
        "pop rbp",
        "swapgs",
        "iretq",
        do_syscall_handler_tf = sym do_syscall_handler_tf,
        bad_ret = sym syscall_bad_user_return,
        fb = sym SYSCALL_FALLBACK_STACK,

    );
}

/// # Safety
/// `tf` is the trapframe `syscall_entry` built on the kernel stack.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn do_syscall_handler_tf(tf: *mut TrapFrame) -> *mut TrapFrame {
    // Safety: trapframe is constructed by `syscall_entry` and lives on the kernel stack.
    let tf = unsafe { &mut *tf };
    let core = crate::arch::x86_64::cpu::current_core_id();
    SYSCALL_TF_PTR[core].store(tf as *mut _ as u64, AtomicOrdering::Release);
    let syscall_nr = tf.rax as usize;
    let arg1 = tf.rdi as usize;
    let arg2 = tf.rsi as usize;
    let arg3 = tf.rdx as usize;
    let arg4 = tf.r10 as usize;
    let arg5 = tf.r8 as usize;
    let arg6 = tf.r9 as usize;
    let ret = do_syscall_handler(syscall_nr, arg1, arg2, arg3, arg4, arg5, arg6);
    SYSCALL_TF_PTR[core].store(0, AtomicOrdering::Release);
    tf.rax = ret as u64;
    tf
}

/// 実際のシステムコール処理を行う関数
#[unsafe(no_mangle)]
pub extern "C" fn do_syscall_handler(
    syscall_nr: usize,
    arg1: usize,
    arg2: usize,
    arg3: usize,
    arg4: usize,
    arg5: usize,
    arg6: usize,
) -> usize {
    // Bounds guard: invalid syscall numbers return -ENOSYS (Linux-compatible)
    if syscall_nr >= SYSCALL_TABLE.len() {
        return (-ENOSYS) as usize;
    }
    // syscall番号に応じた引数数の検証
    let expected_args = match syscall_nr {
        syscall_nr::SYS_READ | syscall_nr::SYS_WRITE => 3,
        syscall_nr::SYS_EXIT => 1,
        syscall_nr::SYS_GET_SCANCODE
        | syscall_nr::SYS_REENABLE_IRQ1
        | syscall_nr::SYS_EXO_RESET_RING
        | syscall_nr::SYS_STORAGE_GET_PID => 0,
        syscall_nr::SYS_EXO_FORCE_REBIND_RING => 1,
        syscall_nr::SYS_STORAGE_NAMESPACE_GRANT | syscall_nr::SYS_STORAGE_IPC_SUBMIT => 2,
        syscall_nr::SYS_STORAGE_DMA_ATTACH => 3,
        syscall_nr::SYS_STORAGE_QUEUE_DMA_INFO => 2,
        syscall_nr::SYS_STORAGE_QUEUE_DEBUG_SLOT => 2,
        syscall_nr::SYS_STORAGE_DMA_FETCH => 3,
        syscall_nr::SYS_STORAGE_DMA_COPY => 2,
        syscall_nr::SYS_STORAGE_DMA_REGIONS => 2,
        syscall_nr::SYS_STORAGE_COMPLETION_PUSH => 1,
        syscall_nr::SYS_STORAGE_COMPLETION_POLL => 2,
        _ => 6, // 未知のsyscallは全引数を許可
    };

    // 期待する引数数を超える場合の警告（ガベージ値の検出）
    if expected_args <= 3 && (arg4 != 0 || arg5 != 0 || arg6 != 0) {}

    if syscall_nr == syscall_nr::SYS_EXO_BIND_IRQ {
        serial_println!(
            "[SYSTRACE] dispatch bind_irq cap=0x{:x} ring=0x{:x} len={}",
            arg1,
            arg2,
            arg3
        );
    }

    let result = if let Some(handler) = SYSCALL_TABLE[syscall_nr] {
        // 未使用引数を0でクリアして渡す
        let clean_arg4 = if expected_args > 3 { arg4 } else { 0 };
        let clean_arg5 = if expected_args > 4 { arg5 } else { 0 };
        let clean_arg6 = if expected_args > 5 { arg6 } else { 0 };
        handler(arg1, arg2, arg3, clean_arg4, clean_arg5, clean_arg6)
    } else {
        // 未実装システムコールは Linux 互換で -ENOSYS を返す
        (-ENOSYS) as usize
    };

    if syscall_nr == syscall_nr::SYS_STORAGE_IPC_SUBMIT {
        let pid = crate::proc::current_pid().unwrap_or(0);
        serial_println!(
            "[SYSTRACE] sys_storage_ipc_submit returning pid={} result=0x{:x}",
            pid,
            result
        );
        let rsp_val: u64;
        let rbp_val: u64;
        unsafe {
            core::arch::asm!("mov {}, rsp", out(reg) rsp_val);
            core::arch::asm!("mov {}, rbp", out(reg) rbp_val);
        }
        let core_snapshot = crate::arch::x86_64::cpu::current_core_id();
        serial_println!(
            "[SYSTRACE] storage submit exit snapshot core={} pid={} rsp=0x{:x} rbp=0x{:x}",
            core_snapshot,
            pid,
            rsp_val,
            rbp_val
        );
        let armed = HANDOFF_ARMED[core_snapshot].load(AtomicOrdering::Acquire);
        let resume = HANDOFF_RESUME_REQ[core_snapshot].load(AtomicOrdering::Acquire);
        let target = HANDOFF_PID[core_snapshot].load(AtomicOrdering::Acquire);
        let cur_on_core = crate::proc::current_pid_for_core(core_snapshot);
        serial_println!(
            "[SCHED][HANDOFF][trace] core={} armed={} resume_req={} target={} current={:?}",
            core_snapshot,
            armed,
            resume,
            target,
            cur_on_core
        );
    }

    // ---- Phase9a: scheduler handoff deferred parent-resume at a safe point ----
    // タイマISRで親復帰要求が立っている場合、ISR外のこの安全地点でのみ親へ戻す。
    // ここから先は戻らない（ユーザ親へジャンプ）
    let core = crate::arch::x86_64::cpu::current_core_id();
    if HANDOFF_ARMED[core].load(AtomicOrdering::Acquire)
        && HANDOFF_RESUME_REQ[core].load(AtomicOrdering::Acquire)
    {
        if let Some(cur_pid) = crate::proc::current_pid_for_core(core) {
            let tgt = HANDOFF_PID[core].load(AtomicOrdering::Acquire);
            if tgt != 0 && cur_pid == tgt {
                // clear flags before switching back
                HANDOFF_RESUME_REQ[core].store(false, AtomicOrdering::Release);
                HANDOFF_ARMED[core].store(false, AtomicOrdering::Release);
                HANDOFF_WALL[core].store(0, AtomicOrdering::Release);
                HANDOFF_TICKS[core].store(0, AtomicOrdering::Release);
                HANDOFF_PID[core].store(0, AtomicOrdering::Release);
                crate::serial_println!(
                    "[SCHED][HANDOFF][safe] preempt pid={} -> resume parent (syscall exit)",
                    cur_pid
                );
                let mut parent = HANDOFF_PARENT_PID[core].load(AtomicOrdering::Acquire);
                if parent == 0 {
                    parent = crate::storage::DISPLAYOS_PID;
                }
                // Clear stale sched_hint before resuming the parent.
                // Otherwise, hints set while the child was running (e.g. NetworkOS -> DisplayOS)
                // can immediately preempt the parent right after resume and stall progress.
                let stale_hint_take = crate::sched::hint::peek_next_identity(core)
                    .ok()
                    .flatten()
                    .and_then(|identity| crate::sched::hint::take_next_exact(identity).ok());
                // Save current syscall return value into the interrupted TrapFrame and yield.
                let _ = sys_exo_yield_to_with_hint(parent as usize, result, stale_hint_take);
                return 0;
            }
        }
    }

    // ---- Phase9b: safe resched path at syscall return ----
    // 割り込み直下では切り替えず、ここ（安全地点）で mailbox の next を見て yield_to
    let current_pid = crate::proc::current_pid().unwrap_or(0);
    let is_display = current_pid == crate::storage::DISPLAYOS_PID;
    // NOTE: DisplayOS は「任意の syscall 直後にタイマyieldで制御フローが分断」されると、
    // 進行中のブートストラップ（storage/mount 等）が途中で止まりやすい。
    // そのため DisplayOS 実行中のタイマyieldは抑止し、DisplayOS 側の scheduler handoff に委譲する。
    let skip_resched_for_display = is_display;
    let skip_resched_for_storage_submit =
        syscall_nr == syscall_nr::SYS_STORAGE_IPC_SUBMIT && is_display;
    let resched = crate::sched::should_resched_and_clear(core);
    if resched && !skip_resched_for_display {
        let current_pid_on_core = crate::proc::current_pid_for_core(core).unwrap_or(0);
        // Scheduler handoff 量子中は target を継続実行させる（hint yield で別pidへ飛ぶと wall timeout になりやすい）。
        let skip_yield_for_handoff = HANDOFF_ARMED[core].load(AtomicOrdering::Acquire)
            && HANDOFF_PID[core].load(AtomicOrdering::Acquire) == current_pid_on_core
            && current_pid_on_core != 0;
        if !skip_yield_for_handoff {
            let hint_identity = crate::sched::hint::peek_next_identity(core).ok().flatten();
            if let Some(hint_identity) = hint_identity {
                let pid = hint_identity.pid();
                let Ok(hint_take) = crate::sched::hint::take_next_exact(hint_identity) else {
                    return result;
                };
                // runnable 確認（PROC_TABLE 上でスロットがアクティブか）
                let runnable = {
                    let tbl = crate::proc::PROC_TABLE.lock();
                    tbl.get_opt(pid).map(|pe| pe.cr3_phys != 0).unwrap_or(false)
                };
                if runnable {
                    crate::serial_println!("[SCHED] yield_to pid={} (timer)", pid);
                    // 以降は戻らない（ユーザへジャンプする）
                    let _ = sys_exo_yield_to_with_hint(pid as usize, result, Some(hint_take));
                } else {
                    crate::serial_println!(
                        "[SCHED] skip yield_to pid={} (not runnable: no CR3)",
                        pid
                    );
                    hint_take.consume();
                    let display_fallback = crate::storage::display_pid().unwrap_or(0);
                    if display_fallback != 0 && display_fallback != current_pid_on_core {
                        crate::serial_println!(
                            "[SCHED] fallback yield_to display pid={} current={} (hint unrunnable)",
                            display_fallback,
                            current_pid_on_core
                        );
                        let _ = sys_exo_yield_to(display_fallback as usize, result, 0, 0, 0, 0);
                    }
                }
            }
        }
    } else if resched && skip_resched_for_storage_submit {
        crate::serial_println!(
            "[SCHED] defer timer yield core={} reason=storage_ipc_submit pid={}",
            core,
            current_pid
        );
    }

    result
}

#[unsafe(no_mangle)]
extern "C" fn syscall_bad_user_return(rip: u64) -> ! {
    crate::serial_println!("[FATAL] sysret to NULL RIP detected; halting");
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::PlatformStopReason::X86BadUserReturn,
        &[crate::stop::held(crate::stop::held_key::ADDRESS, rip)],
    )
}

// トレース無効化

/// sys_read システムコール実装
pub(super) fn sys_read(fd: usize, buf: usize, count: usize, _: usize, _: usize, _: usize) -> usize {
    // 引数の妥当性チェック
    if fd != 0 {
        serial_println!("[ERROR] sys_read: unsupported fd={}", fd);
        return usize::MAX; // STDIN以外は未対応
    }
    if count == 0 {
        serial_println!("[WARNING] sys_read: count=0, returning 0");
        return 0;
    }
    if count > 4096 {
        serial_println!("[ERROR] sys_read: count too large: {}", count);
        return usize::MAX; // 異常に大きなcount
    }
    if buf == 0 {
        serial_println!("[ERROR] sys_read: null buffer pointer");
        return usize::MAX; // NULLポインタ
    }

    let phys_off = VirtAddr::new(crate::BOOT_INFO.get().unwrap().physical_memory_offset);

    match fd {
        0 => {
            serial_println!("[DEBUG] sys_read: calling wait_scancode()");
            let sc = crate::drivers::keyboard::wait_scancode();
            serial_println!("[DEBUG] sys_read: got scancode: 0x{:x}", sc);
            if copy_bytes_to_user(phys_off, buf, 0, core::slice::from_ref(&sc)).is_err() {
                return usize::MAX;
            }
            1
        }
        _ => usize::MAX,
    }
}

/// sys_write システムコール実装
pub(super) fn sys_write(
    fd: usize,
    buf: usize,
    count: usize,
    _: usize,
    _: usize,
    _: usize,
) -> usize {
    // 引数の妥当性チェック
    if count == 0 {
        return 0;
    }
    if count > 4096 {
        serial_println!("[ERROR] sys_write: count too large: {}", count);
        return usize::MAX;
    }
    if buf == 0 {
        serial_println!("[ERROR] sys_write: null buffer pointer");
        return usize::MAX;
    }

    let phys_off = VirtAddr::new(crate::BOOT_INFO.get().unwrap().physical_memory_offset);
    let mut user_bytes = Vec::new();
    if user_bytes.try_reserve_exact(count).is_err() {
        return usize::MAX;
    }
    user_bytes.resize(count, 0);
    if copy_bytes_from_user(phys_off, buf, 0, user_bytes.as_mut_slice()).is_err() {
        return usize::MAX;
    }

    match fd {
        1 => {
            // stdout -> ルートに応じて出力（Ring優先/フォールバックでシリアル）＋dmesgリングにもミラー
            let slice = user_bytes.as_slice();
            // 冗長なヘッダダンプは feature で抑止（既定: 非表示）

            // 一時トリミング: 非常に大きい要求は 512 バイトに抑制し、末尾に [TRUNCATED] を付加
            let (limit, truncated) = if count > 1024 {
                (512usize, true)
            } else {
                (count, false)
            };

            // dmesgリングにも生バイトをミラー（後段のダンプでANSIは除去される）
            crate::drivers::log::text_ring::append_bytes(&slice[..limit]);
            // まずは現在の経路が Ring なら、そこへそのまま書き込む（ANSIはDisplayOS側で解釈）
            let Some(pid) = crate::proc::current_pid() else {
                return (-EPERM) as usize;
            };
            if crate::log::try_push_for_pid(pid, &slice[..limit]) {
                // 必要なら末尾トランケーション告知も追記
                if truncated {
                    let _ = crate::log::try_push_for_pid(pid, b"[TRUNCATED]");
                }
                return count;
            }

            // フォールバック: シリアルへテキストとして安全にエンコードして送る（ANSI CSI は除去）
            // - 印字可能ASCII(0x20..=0x7E)と改行/復帰/タブはそのまま
            // - ANSI (ESC [ ... <final 0x40..0x7E>) はスキップ
            // - バックスペース(0x08)は可視化して "<BS>" に変換
            // - それ以外の制御/非ASCIIは捨てる（特に NUL 0x00 は出力しない）
            use uart_16550::SerialPort;
            let mut port = unsafe { SerialPort::new(0x3F8) };
            enum S {
                Normal,
                AfterEsc,
                Csi,
            }
            let mut st = S::Normal;
            for &b in &slice[..limit] {
                match st {
                    S::Normal => {
                        if b == 0x1B {
                            st = S::AfterEsc;
                            continue;
                        }
                        match b {
                            0x20..=0x7E | b'\n' | b'\r' | b'\t' => {
                                port.send(b);
                            }
                            0x08 => {
                                for &c in b"<BS>" {
                                    port.send(c);
                                }
                            }
                            _ => { /* drop */ }
                        }
                    }
                    S::AfterEsc => {
                        if b == b'[' {
                            st = S::Csi;
                        } else {
                            st = S::Normal;
                        }
                    }
                    S::Csi => {
                        if (0x40..=0x7E).contains(&b) {
                            st = S::Normal;
                        }
                    }
                }
            }
            if truncated {
                for &c in b"[TRUNCATED]" {
                    port.send(c);
                }
            }
            count
        }
        _ => usize::MAX, // 未対応のfdはエラー
    }
}
