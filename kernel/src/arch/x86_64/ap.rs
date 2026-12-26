use crate::arch::x86_64::cpu::{
    ApBootDescriptorV1, OnlineTopologyUpdateErrorV1, claim_ap_boot_descriptor_v1,
};
use crate::arch::x86_64::lapic;
use crate::arch::x86_64::{
    core_state::{CORES, CoreState},
    gdt, idt, syscall,
};
use crate::early_println;
use x86_64::instructions::hlt;
use x86_64::instructions::interrupts as intr;

#[unsafe(no_mangle)]
pub extern "C" fn ap_main(apic_id: u32, logical_slot: u32, nonce: u64) -> ! {
    let descriptor = ApBootDescriptorV1 {
        apic_id,
        logical_slot,
        nonce,
    };
    // This exact owner transfer races timeout invalidation. Only a successful
    // claim may touch logical-slot-indexed state; a late/stale AP parks here.
    let Ok(mut boot_claim) = claim_ap_boot_descriptor_v1(descriptor) else {
        early_println!(
            "[ERROR] ap_main: stale or invalid descriptor apic={} slot={} nonce={}\n",
            apic_id,
            logical_slot,
            nonce
        );
        ap_boot_reject(crate::stop::BootStopReason::ApStaleDescriptor);
    };
    let core_id = boot_claim.logical_slot();

    // PAT is per-logical-processor state. Publish this CPU as online only
    // after it uses the same cache-type encoding as the BSP.
    unsafe {
        crate::arch::x86_64::paging::init_pat_wc();
    }
    early_println!("[INFO] AP{} reached ap_main\n", apic_id);
    unsafe {
        CORES[core_id].state = CoreState::Hlt32;
    }
    early_println!("[DEBUG] Core{} state -> Hlt32\n", apic_id);

    // このコア専用の GDT/TSS を初期化
    unsafe {
        gdt::init_ap(core_id);
    }

    // SYSCALL/SYSRET 用 MSR は per-core なので AP 側でも初期化する
    unsafe {
        syscall::init_syscall_ap();
    }

    // 各 CPU 用に IDT を再ロード
    idt::init_idt();

    // APのローカルAPICを有効化し、ローカルタイマを周期動作で起動
    // BSP 同様に vector=32（Timer）, divide=16, 初期カウントはラフ値
    lapic::enable();
    {
        let divide = 0b0011u32; // 16
        let init = 10_000_000u32; // 粗い ~10ms 相当（QEMU では十分）
        lapic::init_timer_periodic(32u8, divide, init);
        early_println!("[INIT] AP{} LAPIC timer initialized (periodic)\n", apic_id);
    }

    unsafe {
        CORES[core_id].state = CoreState::Ready64;
    }
    let kernel_root = crate::KERNEL_CR3_PHYS.load(core::sync::atomic::Ordering::Acquire);
    if crate::arch::x86_64::execution::initialize_current_execution_preparing_v1(
        core_id,
        kernel_root,
    )
    .is_err()
    {
        early_println!(
            "[ERROR] ap_main: current execution preparation rejected apic={} slot={} nonce={}\n",
            apic_id,
            logical_slot,
            nonce
        );
        drop(boot_claim);
        ap_boot_reject(crate::stop::BootStopReason::ApPrepareRejected);
    }
    // Doorbell receiver を含む全 per-CPU state が ready になってから、
    // topology と current execution を同じ generation frontier で
    // PREPARING -> ONLINE/EMPTY へ一度だけ公開する。
    if boot_claim
        .publish_online(|slot, generation| {
            crate::arch::x86_64::execution::publish_preparing_current_execution_online_v1(
                slot,
                kernel_root,
                generation,
            )
            .map_err(|_| OnlineTopologyUpdateErrorV1::CurrentExecutionPublicationRejected)
        })
        .is_err()
    {
        if crate::arch::x86_64::execution::invalidate_preparing_current_execution_v1(
            core_id,
            kernel_root,
        )
        .is_err()
        {
            panic!("AP current-execution tombstone publication failed");
        }
        early_println!(
            "[ERROR] ap_main: topology publication rejected apic={} slot={} nonce={}\n",
            apic_id,
            logical_slot,
            nonce
        );
        drop(boot_claim);
        ap_boot_reject(crate::stop::BootStopReason::ApTopologyRejected);
    }
    // 公開済み logical slot としてのみ割り込みを許可する。
    intr::enable();
    early_println!("[DEBUG] Core{} state -> Ready64\n", apic_id);
    early_println!("[INFO] CPU{} online\n", apic_id);

    // AP は現状アイドルとして待機する（ユーザタスクの実行は DisplayOS の handoff に委譲）。
    loop {
        hlt();
    }
}

/// A rejected AP stops through the single primitive.
#[track_caller]
fn ap_boot_reject(reason: crate::stop::BootStopReason) -> ! {
    crate::stop::kernel_stop(abi::stop_record::StopClass::BootReject, reason, &[])
}
