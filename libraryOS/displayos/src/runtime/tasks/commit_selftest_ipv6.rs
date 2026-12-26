use kagiroi_compat_rt as commit_host;

pub(crate) fn influence_selftest() {
    use libos_common::cap::Capability;
    use libos_common::eventtx;

    // --- EventTx influence: allow storageos/networkos -> displayos (xchan doorbell) ---
    let mut ev = Capability::default();
    if let Err(err) = eventtx::event_create(&mut ev, 1, 2, 0) {
        crate::serial_println!("[BOOTCHK][ERROR] influence event_create err={:?}", err);
        return;
    }

    if let Err(err) = commit_host::exo_grant(3, &ev) {
        crate::serial_println!("[BOOTCHK][ERROR] influence grant(storageos) err={:?}", err);
        return;
    }

    if let Err(err) = commit_host::exo_grant(4, &ev) {
        crate::serial_println!("[BOOTCHK][ERROR] influence grant(networkos) err={:?}", err);
        return;
    }
    crate::serial_println!("[BOOTCHK] influence grant(networkos) ok");

    if let Err(err) = commit_host::exo_grant(DIAGNOSTICSOS_PID, &ev) {
        crate::serial_println!(
            "[BOOTCHK][ERROR] influence grant(diagnosticsos) err={:?}",
            err
        );
        return;
    }
    crate::serial_println!("[BOOTCHK] influence grant(diagnosticsos) ok");

    // Missing-binding rejection is diagnostic only; it does not claim forged
    // page rejection or hardware DMA isolation without a real bound context.
    match commit_host::diagnostic_probe_missing_dma_binding_rejection() {
        Ok(()) => {
            crate::serial_println!("[BOOTCHK] influence register_dma missing_binding rejected diagnostic");
        }
        Err(err) => {
            crate::serial_println!(
                "[BOOTCHK][ERROR] influence register_dma missing_binding probe failed err={:?}",
                err
            );
            return;
        }
    }

    crate::serial_println!("[BOOTCHK] influence selftest ok");
}

pub(crate) fn map_protect_selftest() {
    use libos_common::bootinfo::{BootInfo, BOOTINFO_UVA};
    use libos_common::cap::Perm;
    use libos_common::Error;

    let Some(bootinfo) = (unsafe { BootInfo::from_ptr(BOOTINFO_UVA as *const u8) }) else {
        crate::serial_println!("[BOOTCHK][ERROR] map_protect: BootInfo unavailable");
        return;
    };

    let caps = match commit_host::storage_ipc_shm_pages_from_bootinfo(bootinfo as *const BootInfo)
    {
        Ok(c) => c,
        Err(err) => {
            crate::serial_println!(
                "[BOOTCHK][ERROR] map_protect: select_queue_pages err={:?}",
                err
            );
            return;
        }
    };

    // Storage IPC queue pages are tagged with Rights::X (marker) and Rights::D (device/shared).
    // They must never be executable regardless of the requested perm bits.
    let vaddr = 0x1800_0000_8000usize;
    match commit_host::exo_page_map_rootless(&caps[0], vaddr, Perm::R | Perm::W | Perm::X) {
        Err(Error::PermissionDenied) => {
            crate::serial_println!("[BOOTCHK] map_protect: deny_x ok");
        }
        Ok(()) => {
            crate::serial_println!("[BOOTCHK][ERROR] map_protect: deny_x unexpectedly ok");
        }
        Err(err) => {
            crate::serial_println!(
                "[BOOTCHK][ERROR] map_protect: deny_x unexpected err={:?}",
                err
            );
        }
    }
}

pub(crate) fn xchan_selftest() {
    use libos_common::cap::Capability;
    use libos_common::eventtx;
    use libos_common::xchan::{DoorbellDecision, DoorbellGovernor};

    // Governor は「syscall 連打」を抑えることが目的。ここでは自己対象 EventTx を使い、
    // 大量 write を模擬して signals_total が十分小さいことを確認する。
    let mut ev = Capability::default();
    if let Err(err) = eventtx::event_create(&mut ev, 128, 128, 0) {
        crate::serial_println!("[BOOTCHK][ERROR] xchan event_create err={:?}", err);
        return;
    }
    let event_id = eventtx::event_id_of(&ev);

    let cfg = libos_common::kxps_generated::CH_DISPLAY_TO_STORAGE.doorbell_governor;
    let mut gov = DoorbellGovernor::new(cfg);

    let capacity: u32 = 64;
    let mut fill: u32 = 0;
    let mut writes: u32 = 0;
    let mut signals: u32 = 0;

    for _ in 0..256u32 {
        writes = writes.saturating_add(1);
        let before = fill;
        fill = fill.saturating_add(1).min(capacity.saturating_sub(1));
        let decision = gov.on_write(before, fill, capacity);
        if matches!(decision, DoorbellDecision::Signal { .. }) {
            let ok = eventtx::event_signal(&ev).is_ok();
            gov.on_signal_result(ok);
            signals = signals.saturating_add(1);
        }
        // consumer が追従するケースを雑に模擬（fill を周期的に戻す）
        if fill >= 32 {
            fill = 0;
        }
    }

    let mut st = abi::eventtx::EventTxStatsV1::default();
    if let Err(err) = eventtx::event_query(&mut st, event_id) {
        crate::serial_println!("[BOOTCHK][ERROR] xchan event_query err={:?}", err);
        return;
    }

    // 256 write で signal を大幅に間引けていること（上限は安全側に広く取る）。
    if st.signals_total > 128 {
        crate::serial_println!(
            "[BOOTCHK][ERROR] xchan selftest too_many_signals total={} writes={} signals={}",
            st.signals_total,
            writes,
            signals
        );
        return;
    }

    crate::serial_println!(
        "[BOOTCHK] xchan selftest ok total={} writes={} signals={}",
        st.signals_total,
        writes,
        signals
    );
}

pub(crate) fn hud_ordinance_tick() {
    use abi::capability::CapabilityInfoV1;

    let caps_total = {
        let mut buf = [CapabilityInfoV1::default(); 1];
        commit_host::exo_cap_query(0, &mut buf)
            .map(|n| n as u32)
            .unwrap_or(0)
    };
    // A machine that does not answer has no lease counts: that is not the
    // same as zero leases, and whoever shows them has to know.
    let lease = libos_common::lease::exo_lease_stats().ok();
    let mut doorbell = abi::eventtx::EventTxStatsV1::default();
    let _ = libos_common::eventtx::event_query(&mut doorbell, 0);
    let orch_state = crate::orchestrator::orchestrator_state() as u8;
    let spec_prefix = u32::from_be_bytes([
        spec_hash_generated::SPEC_HASH[0],
        spec_hash_generated::SPEC_HASH[1],
        spec_hash_generated::SPEC_HASH[2],
        spec_hash_generated::SPEC_HASH[3],
    ]);

    drivers::framebuffer::hud_update_ordinance(
        caps_total,
        lease,
        doorbell,
        orch_state,
        spec_prefix,
    );
}

pub(crate) fn pf_demo_touch(pages: usize, fill: u8) -> usize {
    fn pf_demo_page_present(page: usize) -> bool {
        let mut out = [0u64; 2];
        if out.len() / 2 < 1 {
            return false;
        }
        match commit_host::sys_debug_pte_query(page, 1, out.as_mut_ptr() as usize) {
            Ok(1) => (out[0] & 0x1) != 0 && out[1] != 0,
            Ok(_) => false,
            Err(_) => false,
        }
    }
    fn pf_demo_ensure_page_mapped(page: usize, perm_bits: libos_common::cap::Perm) -> bool {
        match commit_host::exo_alloc_and_map_rootless(page, perm_bits) {
            Ok(()) => true,
            Err(libos_common::Error::InvalidArgument) if pf_demo_page_present(page) => true,
            Err(
                libos_common::Error::InvalidArgument
                | libos_common::Error::PermissionDenied
                | libos_common::Error::NotFound
                | libos_common::Error::WouldBlock
                | libos_common::Error::IOError,
            ) => {
                let prot = (libos_common::MmapProt::READ | libos_common::MmapProt::WRITE).to_raw();
                let flags = (libos_common::MmapFlags::PRIVATE
                    | libos_common::MmapFlags::ANONYMOUS
                    | libos_common::MmapFlags::FIXED)
                    .to_raw();
                commit_host::sys_mmap(page, PF_DEMO_PAGE_BYTES, prot, flags, -1, 0).is_ok()
                    || pf_demo_page_present(page)
            }
        }
    }

    crate::serial_println!("[PF][demo] touch enter pages={} fill=0x{:02x}", pages, fill);
    let limit = PF_DEMO_PAGE_COUNT.min(PF_DEMO_TOUCH_LIMIT);
    let count = pages.min(limit);
    if count == 0 {
        crate::serial_println!("[PF][demo] touch ignored (count=0)");
        return 0;
    }
    LAST_TOUCH_PAGES.store(count, AtomicOrdering::Relaxed);
    LAST_TOUCH_FILL.store(fill as usize, AtomicOrdering::Relaxed);
    let perm_bits = libos_common::cap::Perm::R | libos_common::cap::Perm::W;
    for i in 0..count {
        let va = PF_DEMO_BASE + i * PF_DEMO_PAGE_BYTES;
        if !pf_demo_ensure_page_mapped(va, perm_bits) {
            crate::serial_println!("[PF][demo] alloc/map failed uva=0x{:x}", va);
            continue;
        }
        unsafe {
            core::ptr::write_bytes(va as *mut u8, fill, PF_DEMO_PAGE_BYTES);
        }
    }
    crate::reclaim::register_touched_range(PF_DEMO_BASE, count);
    crate::serial_println!("[PF][demo] touch pages={} fill=0x{:02x}", count, fill);
    count
}

pub(crate) fn pf_demo_reset() -> bool {
    match commit_host::sys_munmap(PF_DEMO_BASE, PF_DEMO_LEN) {
        Ok(()) => {
            crate::serial_println!("[PF][demo] reset munmap ok");
            true
        }
        Err(err) => {
            crate::serial_println!("[PF][demo] reset munmap err={:?}", err);
            false
        }
    }
}

#[cfg(feature = "verify-reclaim-swap")]
pub(crate) fn verify_reclaim_swap_selftest() {
    crate::reclaim::reset_state("verify_reclaim_swap_start");
    crate::swap::reset_for_recovery("verify_reclaim_swap_start");
    let _ = pf_demo_reset();
    let touched = pf_demo_touch(64, 0x5A);
    if touched == 0 {
        crate::serial_println!("[RECLAIM][verify] touch failed");
        pf_demo_print_stats();
        shell_poweroff();
    }
    let force_pages = touched.min(32).max(1);
    crate::reclaim::force_swap_out_range(PF_DEMO_BASE, force_pages);
    let mut swapped_before = crate::reclaim::swapped_len();
    if swapped_before == 0 {
        for _ in 0..8 {
            crate::reclaim::drive();
            swapped_before = crate::reclaim::swapped_len();
            if swapped_before > 0 {
                break;
            }
        }
    }
    if swapped_before == 0 {
        crate::serial_println!("[RECLAIM][verify] swapout missing swapped=0");
        pf_demo_print_stats();
        shell_poweroff();
    }
    crate::serial_println!("[RECLAIM][verify] swapout ok swapped={}", swapped_before);
    let mut swaps_seen = 0usize;
    for _ in 0..force_pages {
        if let Some(uva) = crate::reclaim::peek_swapped_uva() {
            unsafe {
                core::ptr::read_volatile(uva as *const u8);
            }
            swaps_seen = swaps_seen.saturating_add(1);
        } else {
            break;
        }
    }
    if swaps_seen == 0 {
        crate::serial_println!("[RECLAIM][verify] swapin skip (no swapped uva)");
        pf_demo_print_stats();
        shell_poweroff();
    }
    let swapped_after = crate::reclaim::swapped_len();
    if swapped_after < swapped_before {
        crate::serial_println!(
            "[RECLAIM][verify] swapin ok swapped_before={} swapped_after={} observed={}",
            swapped_before,
            swapped_after,
            swaps_seen
        );
    } else {
        crate::serial_println!(
            "[RECLAIM][verify] swapin incomplete swapped_before={} swapped_after={} observed={}",
            swapped_before,
            swapped_after,
            swaps_seen
        );
    }
    pf_demo_print_stats();
    shell_poweroff();
}

pub(crate) const DIAG_SNAPSHOT_DEFAULT_ENTRIES: usize = 32;

pub(crate) fn run_diag_snapshot(max_entries: usize) {
    if max_entries == 0 {
        crate::shell::commands::fail_said("[diag] max_entries must be >0\n");
        crate::serial_println!("[SHELL] diag snapshot skipped max_entries=0");
        return;
    }
    match diagnostics::collect_ordinance_snapshot(max_entries) {
        Ok(mut snap) => {
            snap.xchan = Some(commit_host::xchan_flow_telemetry_snapshot());
            snap.gate = Some(crate::orchestrator::gate_flow_telemetry_snapshot());
            let json = diagnostics::ordinance_snapshot_to_json(&snap);
            let path = "diag.json";
            match fs_shell::ramfs().write_all(path, json.as_bytes()) {
                Ok(()) => {
                    framebuffer::write_str("[diag] snapshot -> ");
                    framebuffer::write_str(path);
                    framebuffer::write_str("\n");
                    crate::serial_println!(
                        "[SHELL] diag snapshot ok path={} entries={} tele_ver={}",
                        path,
                        snap.proc_entries.len(),
                        snap.telemetry.version
                    );
                }
                Err(err) => {
                    crate::shell::commands::fail_said("[diag] write failed\n");
                    crate::serial_println!("[SHELL] diag snapshot write err={:?}", err);
                }
            }
        }
        Err(err) => {
            crate::shell::commands::fail_said("[diag] snapshot failed\n");
            crate::serial_println!("[SHELL] diag snapshot err={:?}", err);
        }
    }
}

pub(crate) fn run_net_status(max_entries: usize) {
    let max_entries = if max_entries == 0 {
        DIAG_SNAPSHOT_DEFAULT_ENTRIES
    } else {
        max_entries
    };
    let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
    if boot_info_ptr.is_null() {
        crate::shell::commands::fail_said("[net] cfg unavailable (bootinfo)\n");
    } else {
        let _ = spawn_network_if_needed("net_status");
        let cfg_res = net_cfg_get_with_retry(boot_info_ptr, NET_CMD_STATUS_TIMEOUT_MS);
        match cfg_res {
            Ok(cfg) => {
                framebuffer::write_str("[net] cfg ip=");
                write_ipv4_to_fb(cfg.ip);
                framebuffer::write_str(" mask=");
                write_ipv4_to_fb(cfg.mask);
                framebuffer::write_str(" gw=");
                write_ipv4_to_fb(cfg.gw);
                if cfg.dns_count > 0 {
                    framebuffer::write_str(" dns0=");
                    write_ipv4_to_fb(cfg.dns[0]);
                    if cfg.dns_count > 1 {
                        framebuffer::write_str(" dns1=");
                        write_ipv4_to_fb(cfg.dns[1]);
                    }
                }
                framebuffer::write_str(" lease_s=");
                write_dec_u32(cfg.lease_seconds);
                framebuffer::write_char('\n');
                crate::serial_println!(
                    "[NET] cfg ip={}.{}.{}.{} mask={}.{}.{}.{} gw={}.{}.{}.{} dns0={}.{}.{}.{} dns1={}.{}.{}.{} dns_count={} lease_s={}",
                    cfg.ip[0],
                    cfg.ip[1],
                    cfg.ip[2],
                    cfg.ip[3],
                    cfg.mask[0],
                    cfg.mask[1],
                    cfg.mask[2],
                    cfg.mask[3],
                    cfg.gw[0],
                    cfg.gw[1],
                    cfg.gw[2],
                    cfg.gw[3],
                    cfg.dns[0][0],
                    cfg.dns[0][1],
                    cfg.dns[0][2],
                    cfg.dns[0][3],
                    cfg.dns[1][0],
                    cfg.dns[1][1],
                    cfg.dns[1][2],
                    cfg.dns[1][3],
                    cfg.dns_count,
                    cfg.lease_seconds
                );
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] cfg unavailable\n");
                crate::serial_println!("[SHELL] net cfg err={:?}", err);
            }
        }
    }
    match diagnostics::collect_ordinance_snapshot(max_entries) {
        Ok(mut snap) => {
            snap.xchan = Some(commit_host::xchan_flow_telemetry_snapshot());
            snap.gate = Some(crate::orchestrator::gate_flow_telemetry_snapshot());
            let json = diagnostics::ordinance_snapshot_to_json(&snap);
            // framebuffer は長文を流すと巻き戻るので先頭のみ表示、全文は serial に出す
            let preview_len = core::cmp::min(240, json.len());
            framebuffer::write_str("[net] status ");
            framebuffer::write_str(&json[..preview_len]);
            if json.len() > preview_len {
                framebuffer::write_str("... (truncated)\n");
            } else {
                framebuffer::write_char('\n');
            }
            crate::serial_println!(
                "[SHELL] net status ok len={} tele_ver={}",
                json.len(),
                snap.telemetry.version
            );
            crate::serial_println!("[NET] status {}", json);
        }
        Err(err) => {
            crate::shell::commands::fail_said("[net] status failed\n");
            crate::serial_println!("[SHELL] net status err={:?}", err);
        }
    }
}

pub(crate) const NET_CMD_TIMEOUT_MS: u64 = 20_000;
pub(crate) const NET_CMD_TIMEOUT_EXT_MS: u64 = 90_000;
pub(crate) const NET_CMD_STATUS_TIMEOUT_MS: u64 = 2_000;

#[derive(Clone, Copy, Debug)]
pub(crate) enum NetSockMode {
    V0,
    V1,
}

pub(crate) fn net_wait_tick() {
    if bootinfo_has_virtio_net() {
        // Shell 直列実行中でも NetworkOS を強制的に前進させる
        drive_networkos_once("net_wait_tick");
    }
    // HVF/headless で TIMER0 が停滞するケースを避け、ハングせず前進させる
    kagiroi_rt::wait::wait_nohang(WaitSet::TIMER0);
    orchestrator::soft_tick_once();
}

#[inline]
fn net_cmd_recover_client(reason: &str) {
    commit_host::net_socket::reset_client_state();
    commit_host::net_socket::reset_client_state_v1();
    crate::serial_println!("[SHELL] net client reset reason={}", reason);
}

#[inline]
pub(crate) fn net_cmd_error_is_retryable(err: Error) -> bool {
    matches!(err, Error::WouldBlock | Error::NotFound)
}

pub(crate) fn write_ipv4_to_fb(ip: [u8; 4]) {
    write_dec_u32(ip[0] as u32);
    framebuffer::write_char('.');
    write_dec_u32(ip[1] as u32);
    framebuffer::write_char('.');
    write_dec_u32(ip[2] as u32);
    framebuffer::write_char('.');
    write_dec_u32(ip[3] as u32);
}

pub(crate) fn write_ipv6_to_fb(ip: [u8; 16]) {
    for idx in 0..8 {
        let base = idx * 2;
        let part = u16::from_be_bytes([ip[base], ip[base + 1]]);
        write_hex_u32(part as u32);
        if idx != 7 {
            framebuffer::write_char(':');
        }
    }
}

pub(crate) fn parse_ipv4_token(tok: &[char]) -> Option<[u8; 4]> {
    if tok.is_empty() {
        return None;
    }
    let mut out = [0u8; 4];
    let mut idx = 0usize;
    let mut acc: u32 = 0;
    let mut has_digit = false;
    for &ch in tok {
        if ch == '.' {
            if !has_digit || idx >= 4 || acc > 255 {
                return None;
            }
            out[idx] = acc as u8;
            idx += 1;
            acc = 0;
            has_digit = false;
            continue;
        }
        if !ch.is_ascii_digit() {
            return None;
        }
        acc = acc
            .saturating_mul(10)
            .saturating_add((ch as u8 - b'0') as u32);
        has_digit = true;
        if acc > 255 {
            return None;
        }
    }
    if !has_digit || idx != 3 || acc > 255 {
        return None;
    }
    out[idx] = acc as u8;
    Some(out)
}

pub(crate) fn parse_ipv6_token(tok: &[char]) -> Option<[u8; 16]> {
    if tok.is_empty() {
        return None;
    }
    let mut hextets = [0u16; 8];
    let mut count = 0usize;
    let mut idx = 0usize;
    let mut double_colon: Option<usize> = None;
    let mut val: u16 = 0;
    let mut digits = 0usize;

    while idx < tok.len() {
        let ch = tok[idx];
        if ch == ':' {
            if digits == 0 {
                if idx + 1 < tok.len() && tok[idx + 1] == ':' {
                    if double_colon.is_some() {
                        return None;
                    }
                    double_colon = Some(count);
                    idx += 2;
                    if idx >= tok.len() {
                        break;
                    }
                    continue;
                }
                return None;
            }
            if count >= hextets.len() {
                return None;
            }
            hextets[count] = val;
            count += 1;
            val = 0;
            digits = 0;
            idx += 1;
            if idx < tok.len() && tok[idx] == ':' {
                if double_colon.is_some() {
                    return None;
                }
                double_colon = Some(count);
                idx += 1;
            }
            continue;
        }
        if !ch.is_ascii_hexdigit() {
            return None;
        }
        let digit = ch.to_digit(16)? as u16;
        val = val.saturating_mul(16).saturating_add(digit);
        digits += 1;
        if digits > 4 {
            return None;
        }
        idx += 1;
    }

    if digits > 0 {
        if count >= hextets.len() {
            return None;
        }
        hextets[count] = val;
        count += 1;
    } else if double_colon.is_none() {
        return None;
    }

    let mut full = [0u16; 8];
    if let Some(dc) = double_colon {
        if count > 8 {
            return None;
        }
        let tail_len = count.saturating_sub(dc);
        let zeros = 8usize.saturating_sub(count);
        let copy_len = dc.min(8);
        full[..copy_len].copy_from_slice(&hextets[..copy_len]);
        for i in 0..tail_len.min(8 - dc - zeros) {
            full[dc + zeros + i] = hextets[dc + i];
        }
    } else {
        if count != 8 {
            return None;
        }
        full.copy_from_slice(&hextets);
    }

    let mut out = [0u8; 16];
    for i in 0..8 {
        let bytes = full[i].to_be_bytes();
        out[i * 2] = bytes[0];
        out[i * 2 + 1] = bytes[1];
    }
    Some(out)
}
