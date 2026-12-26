use kagiroi_compat_rt as tls_host;

pub(crate) fn net_cmd_tls_host(boot_info_ptr: *const BootInfo, host: &str, port: u16) {
    let resolved = net_resolve_with_retry(
        boot_info_ptr,
        host,
        "tls resolve",
        "net tls resolve",
        "net_tls_resolve_timeout",
        NET_CMD_TIMEOUT_EXT_MS,
    );
    let Some((dst_ip, _ttl)) = resolved else {
        return;
    };
    framebuffer::write_str("[net] tls ip=");
    write_ipv4_to_fb(dst_ip);
    framebuffer::write_char('\n');
    net_cmd_tls_probe(boot_info_ptr, host, port, TlsTargetAddr::V4(dst_ip));
}
pub(crate) fn net_cmd_tls_host6(boot_info_ptr: *const BootInfo, host: &str, port: u16) {
    let resolved = net_resolve6_with_retry(
        boot_info_ptr,
        host,
        "tls6 resolve",
        "net tls6 resolve",
        "net_tls6_resolve_timeout",
        NET_CMD_TIMEOUT_EXT_MS,
    );
    let Some((dst_ip, _ttl)) = resolved else {
        return;
    };
    framebuffer::write_str("[net] tls6 ip=");
    write_ipv6_to_fb(dst_ip);
    framebuffer::write_char('\n');
    net_cmd_tls_probe(boot_info_ptr, host, port, TlsTargetAddr::V6(dst_ip));
}

pub(crate) fn pf_demo_print_stats() {
    if let Ok(t) = libos_common::query_telemetry() {
        pfault::sync_fault_stats(t.user_page_faults);
    }
    let stats = pfault::demand_zero_stats();
    framebuffer::write_str("[pf] regions=");
    udec_print(stats.active_regions as u64);
    framebuffer::write_str(" faults=");
    udec_print(stats.faults_served as u64);
    framebuffer::write_char('\n');
    crate::serial_println!(
        "[PF][demo] stats regions={} faults={}",
        stats.active_regions,
        stats.faults_served
    );
    let last_pages = LAST_TOUCH_PAGES.load(AtomicOrdering::Relaxed);
    let last_fill = LAST_TOUCH_FILL.load(AtomicOrdering::Relaxed) as u8;
    crate::serial_println!("[pf] touched pages={} fill=0x{:02x}", last_pages, last_fill);
    if let Ok(t) = libos_common::query_telemetry() {
        crate::serial_println!(
            "[PF][ring][stats] addr=0x{:x} code=0x{:x} pid_hint={} faults={} last=0x{:x}/0x{:x} status=auto user_cnt={}",
            t.last_user_page_fault_addr,
            t.last_user_page_fault_code,
            t.last_user_page_fault_pid,
            stats.faults_served,
            t.last_user_page_fault_addr,
            t.last_user_page_fault_code,
            t.user_page_faults
        );
    } else {
        crate::serial_println!(
            "[PF][ring] addr=0x{:x} code=0x{:x} telemetry=unavailable status=auto",
            0,
            0
        );
    }
}

pub(crate) fn shell_poweroff() -> ! {
    framebuffer::write_str("[system] poweroff requested\n");
    if let Some(note) = crate::runtime::tasks::host_view::shutdown_note() {
        framebuffer::write_str(note.as_str());
        framebuffer::write_str("\n");
    }
    framebuffer::write_str("[system] waiting for shutdown...\n");
    exit_display_process_for_shutdown("shell_poweroff");
}

/// Longest time the exit spends handing its last KLog2 chunk to a reader.
/// The exit never depends on a reader: without one this bound simply elapses.
const EXIT_KLOG2_HANDOFF_MS: u64 = 2_000;

/// Report what the bound-input stop observed as one structured event.
fn report_bound_input_retirement() -> bool {
    let Some(report) = crate::drivers::input::virtio_input::bound_input_retirement_report() else {
        return false;
    };
    crate::trace::klog2::emit_app_effect_observed(
        0,
        report.effect,
        report.status,
        report.parent_pid,
        report.irq_lines,
    );
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
    true
}

/// Publish the stop report and wait, within the bound, until a reader has
/// acknowledged every published chunk. Nothing here is a condition of the
/// exit: without a reader the bound elapses and the process exits.
fn hand_off_klog2_before_exit() {
    if !crate::trace::klog2::artifact_stream_descriptor_published() {
        let _ = crate::trace::klog2::drain_log_mesh_tick();
        return;
    }
    let deadline = crate::orchestrator::monotonic_ms().saturating_add(EXIT_KLOG2_HANDOFF_MS);
    let mut published = false;
    loop {
        let (now_published, acknowledged) = crate::trace::klog2::artifact_stream_handoff_tick();
        published |= now_published;
        if (published && acknowledged) || crate::orchestrator::monotonic_ms() >= deadline {
            break;
        }
        kagiroi_rt::wait::wait(libos_common::task::WaitSet::TIMER0);
    }
}

pub(crate) fn exit_display_process_for_shutdown(reason: &'static str) -> ! {
    let input_shutdown = crate::drivers::input::virtio_input::shutdown_bound_input_exact();
    if !input_shutdown.allows_process_exit() {
        crate::serial_println!(
            "[SHELL] shutdown_blocked input={:?} reason={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
            input_shutdown,
            reason
        );
        if !input_shutdown.waits_for_parent() {
            // The stop itself did not complete: say so once, then keep custody.
            let _ = report_bound_input_retirement();
        }
        // Keep custody while the parent retirement contract is unavailable.
        // A timer wake does not authorize exit or replay any stop/UNMAP effect.
        loop {
            if input_shutdown.waits_for_parent()
                && crate::drivers::input::virtio_input::bound_input_process_exit_permitted()
            {
                break;
            }
            let _ = crate::trace::klog2::drain_log_mesh_tick();
            kagiroi_rt::wait::wait(libos_common::task::WaitSet::TIMER0);
        }
        if report_bound_input_retirement() {
            hand_off_klog2_before_exit();
        }
    }
    // DisplayOS has no projected power-controller I/O capability. A real
    // machine shutdown belongs to the Orchestrator lifecycle contract; until
    // that contract exists this path terminates only the requesting process.
    crate::serial_println!(
        "[SHELL] shutdown_control=unavailable action=process_exit reason={} role=diagnostic_fallback acceptance_eligible=0 release_proof=0",
        reason
    );
    tls_host::sys_exit(0);
}
