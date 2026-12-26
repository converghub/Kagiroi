//! AP ブートトランポリン - Mini-Step-3-b
//! 16bit → 32bit → 64bit へ昇格して `ap_main()` を呼び出す。
//! 現状は BSP が使用している PML4 (物理0x101000) をそのまま共有し、
//!   スタックもカーネル側で計算した値を使用する簡易実装。
//! 対応 CPU = xAPIC (x2APIC 未対応)。

use crate::BOOT_INFO;
use crate::arch::x86_64::cpu::ApBootDescriptorV1;
use core::ptr;

static AP_TRAMPOLINE_BIN: &[u8] = include_bytes!(env!("TRAMP_BIN"));

/// トランポリン配置アドレス (物理)
pub const TRAMPOLINE_PHYS: u32 = 0x7000;
/// SIPI entry bytes occupy the beginning of the vector page. The mutable
/// `ApShare` layout starts at this fixed, assembly-checked offset.
pub const AP_SHARE_OFFSET: u32 = 8;
// legacy size hint (unused in copy length)

/// BSP が AP 起動前に書き込む共有データ (実モードアドレスで参照されるので\n/// 低物理アドレスに置く)
#[repr(C)]
#[derive(Clone, Copy)]
pub struct ApShare {
    /// 使用する PML4 物理アドレス
    pub pml4_phys: u64,
    /// descriptor が指す logical slot 専用のスタックトップ
    pub stack_top: u64,
    /// 64bit エントリ関数（ap_main）
    pub entry64: u64,
    /// BSP が予約し、AP が exact nonce で claim する private descriptor
    pub descriptor: ApBootDescriptorV1,
}

const _: [(); 40] = [(); core::mem::size_of::<ApShare>()];
const _: [(); 8] = [(); core::mem::align_of::<ApShare>()];
const _: [(); 0] = [(); core::mem::offset_of!(ApShare, pml4_phys)];
const _: [(); 8] = [(); core::mem::offset_of!(ApShare, stack_top)];
const _: [(); 16] = [(); core::mem::offset_of!(ApShare, entry64)];
const _: [(); 24] = [(); core::mem::offset_of!(ApShare, descriptor)];
const _: [(); 0] = [(); core::mem::offset_of!(ApBootDescriptorV1, apic_id)];
const _: [(); 4] = [(); core::mem::offset_of!(ApBootDescriptorV1, logical_slot)];
const _: [(); 8] = [(); core::mem::offset_of!(ApBootDescriptorV1, nonce)];

// 低物理アドレスにリンクさせるため .ap_tramp セクションに配置
#[unsafe(link_section = ".ap_tramp")]
#[unsafe(no_mangle)]
pub static mut AP_SHARE: ApShare = ApShare {
    pml4_phys: 0,
    stack_top: 0,
    entry64: 0,
    descriptor: ApBootDescriptorV1 {
        apic_id: u32::MAX,
        logical_slot: u32::MAX,
        nonce: 0,
    },
};

/// `.ap_tramp` セクション全体を物理 0x7000 にコピーする
pub unsafe fn copy_trampoline() {
    unsafe {
        let src = AP_TRAMPOLINE_BIN.as_ptr();
        let size = AP_TRAMPOLINE_BIN.len();
        let phys_offset = BOOT_INFO.get().unwrap().physical_memory_offset;
        let dst = (phys_offset + TRAMPOLINE_PHYS as u64) as *mut u8;
        ptr::copy_nonoverlapping(src, dst, size);
        // SIPI entry bytes must remain executable. Only initialize the shared
        // structure at the matching assembly offset.
        let ap_share_dst = dst.add(AP_SHARE_OFFSET as usize) as *mut ApShare;
        core::ptr::write_volatile(ap_share_dst, AP_SHARE);
    }
}

/// 共有領域の PML4 とスタックエントリを目的のAP分だけ更新
pub unsafe fn set_ap_share_common(pml4_phys: u64, entry64: u64) {
    unsafe {
        let phys_offset = BOOT_INFO.get().unwrap().physical_memory_offset;
        let dst = (phys_offset + u64::from(TRAMPOLINE_PHYS + AP_SHARE_OFFSET)) as *mut ApShare;
        core::ptr::write_volatile(&mut (*dst).pml4_phys, pml4_phys);
        core::ptr::write_volatile(&mut (*dst).entry64, entry64);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

/// 一度の SIPI に使う exact descriptor と logical-slot stack を公開する。
pub unsafe fn set_ap_boot_descriptor(descriptor: ApBootDescriptorV1, stack_top: u64) {
    unsafe {
        let phys_offset = BOOT_INFO.get().unwrap().physical_memory_offset;
        let dst = (phys_offset + u64::from(TRAMPOLINE_PHYS + AP_SHARE_OFFSET)) as *mut ApShare;
        core::ptr::write_volatile(&mut (*dst).stack_top, stack_top);
        core::ptr::write_volatile(&mut (*dst).descriptor, descriptor);
        core::sync::atomic::fence(core::sync::atomic::Ordering::SeqCst);
    }
}

//--------------  トランポリン本体 (16/32/64bit) ---------------
// このファイルではアセンブリを別途 `ap_trampoline.asm` として記述し、
// ビルドスクリプトで `ap_trampoline.bin` に変換したものを組み込む。
// 先頭には共有データ領域 `ApShare` が配置されている。
