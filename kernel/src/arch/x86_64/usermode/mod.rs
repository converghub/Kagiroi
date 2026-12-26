use crate::arch::x86_64::gdt;
use crate::arch::x86_64::trapframe::TrapFrame;
use x86_64::VirtAddr;

/// Sealed BootInfo の canonical user virtual address.
pub const BOOTINFO_UVA: u64 = 0x2000_0100_0000;

/// ユーザモードへ切り替えるための関数
///
/// # Safety
/// この関数は以下の条件が満たされている場合のみ安全です：
/// - entry_pointが有効なユーザ空間のアドレスを指している（RPL=3）
/// - stack_topが有効なユーザ空間のスタックを指している
/// - 適切なページテーブルが設定されており、以下が満たされている：
///   - entry_pointとstack_topのページがユーザモードでアクセス可能
///   - カーネル空間のページが適切に保護されている
///   - 必要なシステムコールハンドラが設定されている
pub unsafe fn switch_to_user_mode(
    entry_point: VirtAddr,
    stack_top: VirtAddr,
    boot_info_ptr: u64,
) -> ! {
    unsafe {
        // Ensure GS MSRs are sane for upcoming SYSCALL entries from user.
        // Kernel GS base must point to per-CPU GS_DATA; user GS base stays 0 unless set by userland.
        {
            use crate::arch::x86_64::cpu::{GS_DATA, current_core_id};
            use crate::arch::x86_64::msr::{IA32_GS_BASE, IA32_KERNEL_GS_BASE, wrmsr};
            let core = current_core_id();
            let k_gs_base = &GS_DATA[core] as *const _ as u64;
            // Refresh MSRs in case prior paths clobbered them
            wrmsr(IA32_KERNEL_GS_BASE, k_gs_base);
            wrmsr(IA32_GS_BASE, 0);
        }
        // セグメントセレクタを取得
        let (user_cs, user_ds) = gdt::get_user_segments();

        // RFLAGS: IF=1 で従来動作に戻す
        const RFLAGS: u64 = 0x202; // IF=1 + 必須のビット1

        // ユーザモードセグメントを一時レジスタに設定してから
        // iretqで必要なスタックフレームを構築
        let user_ss_val: u64 = (user_ds.0 as u64) | 3; // RPL=3
        let user_cs_val: u64 = (user_cs.0 as u64) | 3; // RPL=3
        core::arch::asm!(
            // カーネル側で割り込みを一時禁止（引数レジスタ破壊を防ぐ）
            "cli",
            // 64bit長モードでも互換性のためにデータセグメントをユーザ側に合わせる
            "mov ds, {user_ds_sel}",
            "mov es, {user_ds_sel}",
            "mov fs, {user_ds_sel}",
            "mov gs, {user_ds_sel}",
            // Clear CR8 (APIC TPR) before returning to user.
            // If a prior ISR raised TPR and a path returns to user without resetting it,
            // LAPIC timer IRQs can be masked and RUN_FOR preemption may never fire.
            "xor r10d, r10d",
            "mov cr8, r10",
            // スタックに値をプッシュする順序:
            // SS, RSP, RFLAGS, CS, RIP
            "push {user_ss}",      // ユーザモードのスタックセグメント（RPL=3）
            "push {stack}",        // ユーザモードのスタックポインタ
            "push {rflags}",       // RFLAGS
            "push {user_cs}",      // ユーザモードのコードセグメント（RPL=3）
            "push {entry}",        // エントリーポイント

            // ★★★ 最重要: ユーザーレジスタ完全初期化 ★★★
            // カーネル値残留を根絶してスタック暴走を防ぐ
            "cld",                 // DF=0 (文字列命令方向フラグ)
            "xor rax, rax",        // RAX = 0
            "xor rbx, rbx",        // RBX = 0
            "xor rcx, rcx",        // RCX = 0
            "xor rdx, rdx",        // RDX = 0
            // RDI/RSI はこの後 BootInfo を設定するためクリアしない
            "xor r8,  r8",         // R8  = 0
            "xor r9,  r9",         // R9  = 0
            "xor r10, r10",        // R10 = 0
            "xor r11, r11",        // R11 = 0
            "xor r12, r12",        // R12 = 0
            "xor r13, r13",        // R13 = 0
            // r14 は boot_info 退避用に使用するためクリアしない
            "xor r15, r15",        // R15 = 0

            // boot_info引数は最後に設定（r14 に保持してから RDI/RSI へコピー）
            "mov rdi, r14",        // 第1引数 (SysV ABI)
            "mov rsi, r14",        // 予備: RSI にも複製
            // スタックアラインメント: ここでのRSPは (stack - 8*5) なので 16-byte alignment を満たすように stack 側で -8 済み
            "iretq",               // ユーザモードへ切り替え
            user_ss = in(reg) user_ss_val,
            user_ds_sel = in(reg) user_ss_val,
            stack = in(reg) stack_top.as_u64(),
            rflags = in(reg) RFLAGS,
            user_cs = in(reg) user_cs_val,
            entry = in(reg) entry_point.as_u64(),
            in("r14") boot_info_ptr,
            options(noreturn)
        );
    }
}

/// Save/restore 型の TrapFrame からユーザへ復帰する（iretq）。
///
/// # Safety
/// - `tf` はカーネル空間で有効なポインタであり、`TrapFrame` のレイアウトに従うこと。
/// - `tf` 内の RIP/RSP/CS/SS がユーザ空間として妥当であること。
pub unsafe fn switch_to_user_mode_from_trapframe(tf: *const TrapFrame) -> ! {
    unsafe {
        // Ensure GS MSRs are sane for upcoming SYSCALL entries from user.
        {
            use crate::arch::x86_64::cpu::{GS_DATA, current_core_id};
            use crate::arch::x86_64::msr::{IA32_GS_BASE, IA32_KERNEL_GS_BASE, wrmsr};
            let core = current_core_id();
            let k_gs_base = &GS_DATA[core] as *const _ as u64;
            wrmsr(IA32_KERNEL_GS_BASE, k_gs_base);
            wrmsr(IA32_GS_BASE, 0);
        }

        // セグメントセレクタを取得
        let (_user_cs, user_ds) = gdt::get_user_segments();
        let user_ss_val: u64 = (user_ds.0 as u64) | 3; // RPL=3

        core::arch::asm!(
            "cli",
            // 64bit長モードでも互換性のためにデータセグメントをユーザ側に合わせる
            "mov ds, {user_ds_sel}",
            "mov es, {user_ds_sel}",
            "mov fs, {user_ds_sel}",
            "mov gs, {user_ds_sel}",
            // Clear CR8 (APIC TPR) before returning to user.
            "xor r10d, r10d",
            "mov cr8, r10",
            // Restore GPRs + iretq frame from TrapFrame memory.
            "mov rsp, {tf}",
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
            "iretq",
            user_ds_sel = in(reg) user_ss_val,
            tf = in(reg) tf,
            options(noreturn)
        );
    }
}

pub mod elf_loader;
pub mod stack;
pub mod tests;
