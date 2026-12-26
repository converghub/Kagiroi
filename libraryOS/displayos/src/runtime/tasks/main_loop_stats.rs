pub(crate) fn spawn_network_if_needed(reason: &'static str) -> bool {
    // NetworkOS can own the NIC without its PCI inventory being visible to DisplayOS.
    if register_network_namespace_if_alive(NETWORKOS_PID, reason) {
        return false;
    }
    if !bootinfo_has_virtio_net() {
        crate::serial_println!("[NET] skip spawn (virtio-net not detected)");
        return false;
    }
    if namespace_registry::contains_flavor(LibOsFlavor::Network) {
        let _ = crate::orchestrator::spawn::spawn_enqueue_control_mark_spawned(
            orchestrator::ORCH_NODE_NETWORK,
            NETWORKOS_PID,
            "network_namespace_alive",
        );
        return false;
    }
    let pending = crate::orchestrator::spawn::spawn_pending_network();
    if pending {
        crate::serial_println!(
            "[NET] network spawn already pending (reason={}) transport=orchestrator_v2",
            reason,
        );
        return false;
    }
    framebuffer::write_str("[net] starting NetworkOS...\n");
    crate::serial_println!("[NET] spawn NetworkOS reason={}", reason);
    let queued =
        crate::orchestrator::spawn::spawn_enqueue_request(LibOsFlavor::Network, reason, None);
    crate::serial_println!(
        "[NET] spawn enqueue queued={} reason={} transport=orchestrator_v2",
        queued as u8,
        reason
    );
    queued
}

pub(crate) fn bootinfo_has_virtio_net() -> bool {
    let cached = BOOTINFO_HAS_NET_CACHE.load(AtomicOrdering::Acquire);
    if cached != 0 {
        return cached == 2;
    }
    let mut has_net = false;
    unsafe {
        let boot_info_ptr = display_state_ref().boot_info_ptr;
        let Some(boot_info) = BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) else {
            return false;
        };
        let devs = boot_info.virtio_devices();
        has_net = devs
            .iter()
            .any(|d| d.device_id == 0x1041 || d.device_id == 0x1000 || d.device_id == 0x0001);
        if !has_net {
            has_net = crate::drivers::virtio::mmio_has_virtio_net(boot_info_ptr);
        }
    }
    BOOTINFO_HAS_NET_CACHE.store(if has_net { 2 } else { 1 }, AtomicOrdering::Release);
    has_net
}

// ===== Phase6: ユーザシェル =====
// NetworkOS 自動起動可否。virtio-net が検出され、起動ステートが Mount 以降なら自動 spawn。
// 早期起動は避け、Mount/Runtime 遷移後にのみ起動する（起床競合/初期化競合を抑制）。
pub(crate) const ENABLE_NETWORK_AUTOSPAWN: bool = option_env!("KAGIROI_AUTOSPAWN_NET").is_some();

// 簡易履歴（固定長）: Phase 9.5 仕様 512行リング
pub(crate) static PROC_STATS_AUTO_LOG: AtomicBool = AtomicBool::new(false);

pub(crate) fn proc_stats_auto_log_enabled() -> bool {
    PROC_STATS_AUTO_LOG.load(AtomicOrdering::Relaxed)
}

pub(crate) fn scheduler_policy_label(policy: Policy) -> &'static str {
    match policy {
        Policy::RoundRobin => "RR",
        Policy::Weighted => "Weighted",
    }
}

pub(crate) fn log_scheduler_diff(entry: &SchedDiffEntry) {
    let policy = scheduler_policy_label(entry.policy);
    let kind = entry.kind.label();
    let affinity = entry.affinity_mask;
    if entry.core == u8::MAX {
        match entry.next_hint {
            Some(next_pid) => {
                crate::serial_println!(
                    "[SCHED][RQDIFF] seq={} kind={} core=- pid={} nice={} len={} policy={} next={} affinity=0x{:x}",
                    entry.seq,
                    kind,
                    entry.pid,
                    entry.nice,
                    entry.active_len,
                    policy,
                    next_pid,
                    affinity
                );
            }
            None => {
                crate::serial_println!(
                    "[SCHED][RQDIFF] seq={} kind={} core=- pid={} nice={} len={} policy={} next=- affinity=0x{:x}",
                    entry.seq,
                    kind,
                    entry.pid,
                    entry.nice,
                    entry.active_len,
                    policy,
                    affinity
                );
            }
        }
    } else {
        match entry.next_hint {
            Some(next_pid) => {
                crate::serial_println!(
                    "[SCHED][RQDIFF] seq={} kind={} core={} pid={} nice={} len={} policy={} next={} affinity=0x{:x}",
                    entry.seq,
                    kind,
                    entry.core,
                    entry.pid,
                    entry.nice,
                    entry.active_len,
                    policy,
                    next_pid,
                    affinity
                );
            }
            None => {
                crate::serial_println!(
                    "[SCHED][RQDIFF] seq={} kind={} core={} pid={} nice={} len={} policy={} next=- affinity=0x{:x}",
                    entry.seq,
                    kind,
                    entry.core,
                    entry.pid,
                    entry.nice,
                    entry.active_len,
                    policy,
                    affinity
                );
            }
        }
    }
}

/// 軽量な状態管理付きメインループ入口
pub fn displayos_main_loop() -> ! {
    let phase = DisplayOsPhase::from_u8(DISPLAYOS_PHASE.load(AtomicOrdering::Acquire));
    crate::serial_println!("[FS] displayos_main_loop enter phase={:?}", phase);
    match phase {
        DisplayOsPhase::Initialization => {
            crate::serial_println!("[FS] phase=Initialization -> MainLoop (enter)");
            DISPLAYOS_PHASE.store(DisplayOsPhase::MainLoop as u8, AtomicOrdering::Release);
            crate::runtime::r#loop::run_shell_inner()
        }
        DisplayOsPhase::MainLoop => {
            crate::serial_println!("[FS] phase=MainLoop (reenter)");
            crate::runtime::r#loop::run_shell_inner()
        }
    }
}

pub(crate) fn log_proc_stats_snapshot() {
    let mut raw: [libos_common::proc::ProcStatEntryV1; 64] =
        [libos_common::proc::ProcStatEntryV1::default(); 64];
    if let Some((meta, count)) = ioos::sched::proc_stats(&mut raw) {
        crate::serial_println!(
            "[PS] snapshot version={} active={} returned={} running={} truncated={} ticks={}",
            meta.version,
            meta.active_count,
            meta.returned_count,
            meta.running_count,
            meta.truncated_count,
            meta.scheduler_ticks
        );
        for entry in raw.iter().take(count) {
            crate::serial_println!(
                "[PS] pid={} state={:?} core={} ticks={} last_tick={} cr3=0x{:x} entry=0x{:x}",
                entry.pid,
                entry.state,
                entry.current_core,
                entry.total_ticks,
                entry.last_run_tick,
                entry.cr3_phys,
                entry.entry_point
            );
        }
        if meta.truncated_count > 0 {
            crate::serial_println!(
                "[PS] truncated={} (increase buffer to capture more entries)",
                meta.truncated_count
            );
        }
    } else {
        crate::serial_println!("[PS] snapshot query failed");
    }
}
