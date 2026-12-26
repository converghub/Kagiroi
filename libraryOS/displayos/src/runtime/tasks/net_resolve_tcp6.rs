use kagiroi_compat_rt::{self as net_host_resolve, net_socket as net_socket_resolve};

const fn parse_env_u64(raw: Option<&'static str>, fallback: u64) -> u64 {
    match raw {
        Some(s) => {
            let bytes = s.as_bytes();
            if bytes.is_empty() {
                return fallback;
            }
            let mut acc = 0u64;
            let mut i = 0usize;
            while i < bytes.len() {
                let b = bytes[i];
                if b < b'0' || b > b'9' {
                    return fallback;
                }
                acc = acc.saturating_mul(10).saturating_add((b - b'0') as u64);
                i += 1;
            }
            if acc == 0 {
                fallback
            } else {
                acc
            }
        }
        None => fallback,
    }
}

const NET_INIT_PROBE_WINDOW_MS: u64 =
    parse_env_u64(option_env!("KAGIROI_NET_INIT_PROBE_WINDOW_MS"), 200);

fn format_ipv6(ip: [u8; 16]) -> String {
    let mut s = String::new();
    for idx in 0..8 {
        let base = idx * 2;
        let part = u16::from_be_bytes([ip[base], ip[base + 1]]);
        if idx != 0 {
            s.push(':');
        }
        let _ = write!(s, "{:x}", part);
    }
    s
}

pub(crate) fn net_init_client_with_retry(
    boot_info_ptr: *const BootInfo,
    deadline_ms: u64,
    reason: &'static str,
) -> libos_common::Result<()> {
    let deadline = orchestrator::monotonic_ms().saturating_add(deadline_ms);
    loop {
        match net_socket_resolve::init_client_from_bootinfo(boot_info_ptr) {
            Ok(()) => return Ok(()),
            Err(Error::NotFound) => {
                request_network_progress(reason);
            }
            Err(err) => return Err(err),
        }
        if orchestrator::monotonic_ms() >= deadline {
            return Err(Error::WouldBlock);
        }
        net_wait_tick();
    }
}

pub(crate) fn net_init_client_v1_with_retry(
    boot_info_ptr: *const BootInfo,
    deadline_ms: u64,
    reason: &'static str,
) -> libos_common::Result<()> {
    let deadline = orchestrator::monotonic_ms().saturating_add(deadline_ms);
    let client_net_ns = net_host_resolve::exo_namespace_query(0)
        .map(|cfg| cfg.net.raw())
        .unwrap_or(0);
    loop {
        match net_socket_resolve::init_client_v1_from_bootinfo(
            boot_info_ptr,
            0,
            DISPLAYOS_PID,
            client_net_ns,
        ) {
            Ok(()) => return Ok(()),
            Err(Error::NotFound) | Err(Error::WouldBlock) => {
                request_network_progress(reason);
            }
            Err(err) => return Err(err),
        }
        if orchestrator::monotonic_ms() >= deadline {
            return Err(Error::WouldBlock);
        }
        net_wait_tick();
    }
}

pub(crate) fn net_init_client_mode_with_retry(
    boot_info_ptr: *const BootInfo,
    deadline_ms: u64,
    reason: &'static str,
) -> libos_common::Result<NetSockMode> {
    let deadline = orchestrator::monotonic_ms().saturating_add(deadline_ms);
    loop {
        match net_init_client_v1_with_retry(boot_info_ptr, NET_INIT_PROBE_WINDOW_MS, reason) {
            Ok(()) => return Ok(NetSockMode::V1),
            Err(Error::NotFound) | Err(Error::WouldBlock) => {}
            Err(err) => return Err(err),
        }
        match net_init_client_with_retry(boot_info_ptr, NET_INIT_PROBE_WINDOW_MS, reason) {
            Ok(()) => return Ok(NetSockMode::V0),
            Err(Error::NotFound) | Err(Error::WouldBlock) => {
                request_network_progress(reason);
            }
            Err(err) => return Err(err),
        }
        if orchestrator::monotonic_ms() >= deadline {
            return Err(Error::WouldBlock);
        }
        net_wait_tick();
    }
}

pub(crate) fn net_cfg_get_with_retry(
    boot_info_ptr: *const BootInfo,
    deadline_ms: u64,
) -> libos_common::Result<abi::net::NetCfgV1> {
    let deadline = orchestrator::monotonic_ms().saturating_add(deadline_ms);
    loop {
        let mode =
            net_init_client_mode_with_retry(boot_info_ptr, deadline_ms.min(500), "net_cfg")?;
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::net_cfg_get_v1(),
            NetSockMode::V0 => net_socket_resolve::net_cfg_get(),
        };
        match res {
            Ok(cfg) => return Ok(cfg),
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                request_network_progress("net_cfg_get");
            }
            Err(err) => return Err(err),
        }
        if orchestrator::monotonic_ms() >= deadline {
            return Err(Error::WouldBlock);
        }
        net_wait_tick();
    }
}

pub(crate) fn log_net_sock_snapshot_v1(label: &str) {
    if let Ok(snap) = net_socket_resolve::debug_client_req_snapshot_v1() {
        crate::serial_println!(
            "[NET][sock] v1 client req snapshot label={} slot={} head={} tail={} head_status={} tail_status={} pending_kind={} pending_req_id={}",
            label,
            snap.slot,
            snap.head,
            snap.tail,
            snap.head_status,
            snap.tail_status,
            snap.pending_kind,
            snap.pending_req_id
        );
    }
    if let Ok(snap) = net_socket_resolve::debug_client_resp_snapshot_v1() {
        crate::serial_println!(
            "[NET][sock] v1 client resp snapshot label={} slot={} head={} tail={} head_status={} tail_status={} pending_kind={} pending_req_id={}",
            label,
            snap.slot,
            snap.head,
            snap.tail,
            snap.head_status,
            snap.tail_status,
            snap.pending_kind,
            snap.pending_req_id
        );
    }
}

pub(crate) fn log_input_snapshot(label: &str) {
    let snap = crate::drivers::virtio_input::debug_snapshot();
    crate::serial_println!(
        "[SHELL][INPUT] snapshot label={} devs={} events={} used_adv={} last_ms={} last_type={} last_dev={}",
        label,
        snap.dev_count,
        snap.event_total,
        snap.used_adv_total,
        snap.last_event_ms,
        snap.last_event_type,
        snap.last_dev_idx
    );
}

pub(crate) fn net_cmd_dhcp(boot_info_ptr: *const BootInfo) {
    let _ = spawn_network_if_needed("net_dhcp");
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS);
    let mut last_err: Option<Error> = None;
    loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] dhcp timeout\n");
            crate::serial_println!("[SHELL] net dhcp timeout err={:?}", last_err);
            log_net_sock_snapshot_v1("net_dhcp_timeout");
            log_input_snapshot("net_dhcp_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_dhcp_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::dhcp_start_v1(),
            NetSockMode::V0 => net_socket_resolve::dhcp_start(),
        };
        match res {
            Ok(()) => {
                framebuffer::write_str("[net] dhcp ok\n");
                crate::serial_println!("[SHELL] net dhcp ok");
                return;
            }
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_dhcp");
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] dhcp failed\n");
                crate::serial_println!("[SHELL] net dhcp err={:?}", err);
                return;
            }
        }
        net_wait_tick();
    }
}

pub(crate) fn net_cmd_dns_override(boot_info_ptr: *const BootInfo, ip: [u8; 4], port: u16) {
    let _ = spawn_network_if_needed("net_dns_override");
    // 外部 HTTP は DNS/ARP/ハンドシェイクが長引くケースがあるため拡張タイムアウトを使う。
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS);
    let mut last_err: Option<Error> = None;
    loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] dns-override timeout\n");
            crate::serial_println!(
                "[SHELL] net dns-override timeout ip={}.{}.{}.{} port={} err={:?}",
                ip[0],
                ip[1],
                ip[2],
                ip[3],
                port,
                last_err
            );
            log_net_sock_snapshot_v1("net_dns_override_timeout");
            log_input_snapshot("net_dns_override_timeout");
            return;
        }
        let mode =
            match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_dns_override_init") {
                Ok(mode) => mode,
                Err(err) => {
                    last_err = Some(err);
                    net_wait_tick();
                    continue;
                }
            };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::net_cfg_set_dns_override_v1(ip, port),
            NetSockMode::V0 => net_socket_resolve::net_cfg_set_dns_override(ip, port),
        };
        match res {
            Ok(()) => {
                framebuffer::write_str("[net] dns-override ok\n");
                crate::serial_println!(
                    "[SHELL] net dns-override ok ip={}.{}.{}.{} port={}",
                    ip[0],
                    ip[1],
                    ip[2],
                    ip[3],
                    port
                );
                return;
            }
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_dns_override");
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] dns-override failed\n");
                crate::serial_println!("[SHELL] net dns-override err={:?}", err);
                return;
            }
        }
        net_wait_tick();
    }
}

fn net_resolve_with_retry(
    boot_info_ptr: *const BootInfo,
    name: &str,
    fb_label: &str,
    log_label: &str,
    snapshot_label: &'static str,
    timeout_ms: u64,
) -> Option<([u8; 4], u32)> {
    let _ = spawn_network_if_needed("net_resolve");
    let deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms);
    let mut last_err: Option<Error> = None;
    let mut out_ip = [0u8; 4];
    let mut out_ttl = 0u32;
    loop {
        if orchestrator::monotonic_ms() >= deadline {
            framebuffer::write_str("[net] ");
            framebuffer::write_str(fb_label);
            framebuffer::write_str(" timeout\n");
            crate::serial_println!(
                "[SHELL] {} timeout name={} err={:?}",
                log_label,
                name,
                last_err
            );
            log_net_sock_snapshot_v1(snapshot_label);
            log_input_snapshot(snapshot_label);
            net_cmd_recover_client("net_resolve_timeout");
            return None;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_resolve_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => {
                net_socket_resolve::dns_resolve_v1(name, &mut out_ip, &mut out_ttl)
            }
            NetSockMode::V0 => {
                net_socket_resolve::dns_resolve(name, &mut out_ip, &mut out_ttl)
            }
        };
        match res {
            Ok(()) => return Some((out_ip, out_ttl)),
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_resolve");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] resolve failed\n");
                crate::serial_println!("[SHELL] net resolve err={:?} name={}", Error::IOError, name);
                net_cmd_recover_client("net_resolve_ioerr");
                return None;
            }
            Err(err) => {
                framebuffer::write_str("[net] ");
                framebuffer::write_str(fb_label);
                framebuffer::write_str(" failed\n");
                crate::serial_println!("[SHELL] {} err={:?} name={}", log_label, err, name);
                net_cmd_recover_client("net_resolve_failed");
                return None;
            }
        }
        net_wait_tick();
    }
}

fn net_resolve6_with_retry(
    boot_info_ptr: *const BootInfo,
    name: &str,
    fb_label: &str,
    log_label: &str,
    snapshot_label: &'static str,
    timeout_ms: u64,
) -> Option<([u8; 16], u32)> {
    let _ = spawn_network_if_needed("net_resolve6");
    let deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms);
    let mut last_err: Option<Error> = None;
    let mut out_ip = [0u8; 16];
    let mut out_ttl = 0u32;
    loop {
        if orchestrator::monotonic_ms() >= deadline {
            framebuffer::write_str("[net] ");
            framebuffer::write_str(fb_label);
            framebuffer::write_str(" timeout\n");
            crate::serial_println!(
                "[SHELL] {} timeout name={} err={:?}",
                log_label,
                name,
                last_err
            );
            log_net_sock_snapshot_v1(snapshot_label);
            log_input_snapshot(snapshot_label);
            net_cmd_recover_client("net_resolve6_timeout");
            return None;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_resolve6_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => {
                net_socket_resolve::dns_resolve_v6_v1(name, &mut out_ip, &mut out_ttl)
            }
            NetSockMode::V0 => {
                net_socket_resolve::dns_resolve_v6(name, &mut out_ip, &mut out_ttl)
            }
        };
        match res {
            Ok(()) => return Some((out_ip, out_ttl)),
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_resolve6");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] resolve6 failed\n");
                crate::serial_println!(
                    "[SHELL] net resolve6 err={:?} name={}",
                    Error::IOError,
                    name
                );
                net_cmd_recover_client("net_resolve6_ioerr");
                return None;
            }
            Err(err) => {
                framebuffer::write_str("[net] ");
                framebuffer::write_str(fb_label);
                framebuffer::write_str(" failed\n");
                crate::serial_println!("[SHELL] {} err={:?} name={}", log_label, err, name);
                net_cmd_recover_client("net_resolve6_failed");
                return None;
            }
        }
        net_wait_tick();
    }
}

fn net_cmd_resolve_result(boot_info_ptr: *const BootInfo, name: &str, timeout_ms: u64) -> bool {
    let resolved = net_resolve_with_retry(
        boot_info_ptr,
        name,
        "resolve",
        "net resolve",
        "net_resolve_timeout",
        timeout_ms,
    );
    let Some((out_ip, out_ttl)) = resolved else {
        return false;
    };
    framebuffer::write_str("[net] resolve ok ip=");
    write_ipv4_to_fb(out_ip);
    framebuffer::write_str(" ttl=");
    write_dec_u32(out_ttl);
    framebuffer::write_char('\n');
    crate::serial_println!(
        "[SHELL] net resolve ok name={} ip={}.{}.{}.{} ttl={}",
        name,
        out_ip[0],
        out_ip[1],
        out_ip[2],
        out_ip[3],
        out_ttl
    );
    net_cmd_recover_client("net_resolve_ok");
    true
}

fn net_cmd_resolve6_result(boot_info_ptr: *const BootInfo, name: &str, timeout_ms: u64) -> bool {
    let resolved = net_resolve6_with_retry(
        boot_info_ptr,
        name,
        "resolve6",
        "net resolve6",
        "net_resolve6_timeout",
        timeout_ms,
    );
    let Some((out_ip, out_ttl)) = resolved else {
        return false;
    };
    framebuffer::write_str("[net] resolve6 ok ip=");
    write_ipv6_to_fb(out_ip);
    framebuffer::write_str(" ttl=");
    write_dec_u32(out_ttl);
    framebuffer::write_char('\n');
    let ip_str = format_ipv6(out_ip);
    crate::serial_println!(
        "[SHELL] net resolve6 ok name={} ip={} ttl={}",
        name,
        ip_str,
        out_ttl
    );
    net_cmd_recover_client("net_resolve6_ok");
    true
}

pub(crate) fn net_cmd_resolve(boot_info_ptr: *const BootInfo, name: &str) {
    let _ = net_cmd_resolve_result(boot_info_ptr, name, NET_CMD_TIMEOUT_MS);
}

pub(crate) fn net_cmd_resolve6(boot_info_ptr: *const BootInfo, name: &str) {
    let _ = net_cmd_resolve6_result(boot_info_ptr, name, NET_CMD_TIMEOUT_MS);
}

pub(crate) fn net_cmd_tcp(
    boot_info_ptr: *const BootInfo,
    dst_ip: [u8; 4],
    dst_port: u16,
    payload: &[u8],
    timeout_ms: u64,
) {
    let _ = spawn_network_if_needed("net_tcp");
    let deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms);
    let mut last_err: Option<Error> = None;
    let sock_id = loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] tcp connect timeout\n");
            crate::serial_println!(
                "[SHELL] net tcp connect timeout ip={}.{}.{}.{} port={} err={:?}",
                dst_ip[0],
                dst_ip[1],
                dst_ip[2],
                dst_ip[3],
                dst_port,
                last_err
            );
            log_net_sock_snapshot_v1("net_tcp_connect_timeout");
            log_input_snapshot("net_tcp_connect_timeout");
            net_cmd_recover_client("net_tcp_connect_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_open_v1(dst_ip, dst_port),
            NetSockMode::V0 => net_socket_resolve::tcp_open(dst_ip, dst_port),
        };
        match res {
            Ok(sock) => break sock,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp_open");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp connect failed\n");
                crate::serial_println!("[SHELL] net tcp connect err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp_connect_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp connect failed\n");
                crate::serial_println!("[SHELL] net tcp connect err={:?}", err);
                net_cmd_recover_client("net_tcp_connect_err");
                return;
            }
        }
        net_wait_tick();
    };

    let send_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    loop {
        if orchestrator::monotonic_ms() >= send_deadline {
            crate::shell::commands::fail_said("[net] tcp send timeout\n");
            crate::serial_println!("[SHELL] net tcp send timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp_send_timeout");
            log_input_snapshot("net_tcp_send_timeout");
            net_cmd_recover_client("net_tcp_send_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp_send_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_send_v1(sock_id, payload),
            NetSockMode::V0 => net_socket_resolve::tcp_send(sock_id, payload),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp_send");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp send failed\n");
                crate::serial_println!("[SHELL] net tcp send err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp_send_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp send failed\n");
                crate::serial_println!("[SHELL] net tcp send err={:?}", err);
                net_cmd_recover_client("net_tcp_send_err");
                return;
            }
        }
        net_wait_tick();
    }

    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let recv_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    let mut recv_len: Option<usize> = None;
    loop {
        if orchestrator::monotonic_ms() >= recv_deadline {
            crate::shell::commands::fail_said("[net] tcp recv timeout\n");
            crate::serial_println!("[SHELL] net tcp recv timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp_recv_timeout");
            log_input_snapshot("net_tcp_recv_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp_recv_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_recv_v1(sock_id, &mut buf),
            NetSockMode::V0 => net_socket_resolve::tcp_recv(sock_id, &mut buf),
        };
        match res {
            Ok(n) => {
                recv_len = Some(n);
                break;
            }
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp_recv");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp recv failed\n");
                crate::serial_println!("[SHELL] net tcp recv err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp_recv_ioerr");
                break;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp recv failed\n");
                crate::serial_println!("[SHELL] net tcp recv err={:?}", err);
                break;
            }
        }
        net_wait_tick();
    }

    let close_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    loop {
        if orchestrator::monotonic_ms() >= close_deadline {
            crate::serial_println!("[SHELL] net tcp close timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp_close_timeout");
            log_input_snapshot("net_tcp_close_timeout");
            net_cmd_recover_client("net_tcp_close_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp_close_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_close_v1(sock_id),
            NetSockMode::V0 => net_socket_resolve::tcp_close(sock_id),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp_close");
            }
            Err(Error::IOError) => {
                crate::serial_println!("[SHELL] net tcp close err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp_close_ioerr");
                break;
            }
            Err(err) => {
                crate::serial_println!("[SHELL] net tcp close err={:?}", err);
                net_cmd_recover_client("net_tcp_close_err");
                break;
            }
        }
        net_wait_tick();
    }

    if let Some(n) = recv_len {
        framebuffer::write_str("[net] tcp ok rx=");
        write_dec_u32(n as u32);
        framebuffer::write_char('\n');
        crate::serial_println!(
            "[SHELL] net tcp ok ip={}.{}.{}.{} port={} rx_len={}",
            dst_ip[0],
            dst_ip[1],
            dst_ip[2],
            dst_ip[3],
            dst_port,
            n
        );
    }
}

pub(crate) fn net_cmd_tcp6(
    boot_info_ptr: *const BootInfo,
    dst_ip: [u8; 16],
    dst_port: u16,
    payload: &[u8],
    timeout_ms: u64,
) {
    let _ = spawn_network_if_needed("net_tcp6");
    let deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms);
    let mut last_err: Option<Error> = None;
    let ip_str = format_ipv6(dst_ip);
    let sock_id = loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] tcp6 connect timeout\n");
            crate::serial_println!(
                "[SHELL] net tcp6 connect timeout ip={} port={} err={:?}",
                ip_str,
                dst_port,
                last_err
            );
            log_net_sock_snapshot_v1("net_tcp6_connect_timeout");
            log_input_snapshot("net_tcp6_connect_timeout");
            net_cmd_recover_client("net_tcp6_connect_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp6_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_open_v6_v1(dst_ip, dst_port),
            NetSockMode::V0 => net_socket_resolve::tcp_open_v6(dst_ip, dst_port),
        };
        match res {
            Ok(sock) => break sock,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp6_open");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp6 connect failed\n");
                crate::serial_println!("[SHELL] net tcp6 connect err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp6_connect_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp6 connect failed\n");
                crate::serial_println!("[SHELL] net tcp6 connect err={:?}", err);
                net_cmd_recover_client("net_tcp6_connect_err");
                return;
            }
        }
        net_wait_tick();
    };

    let send_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    loop {
        if orchestrator::monotonic_ms() >= send_deadline {
            crate::shell::commands::fail_said("[net] tcp6 send timeout\n");
            crate::serial_println!("[SHELL] net tcp6 send timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp6_send_timeout");
            log_input_snapshot("net_tcp6_send_timeout");
            net_cmd_recover_client("net_tcp6_send_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp6_send_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_send_v1(sock_id, payload),
            NetSockMode::V0 => net_socket_resolve::tcp_send(sock_id, payload),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp6_send");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp6 send failed\n");
                crate::serial_println!("[SHELL] net tcp6 send err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp6_send_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp6 send failed\n");
                crate::serial_println!("[SHELL] net tcp6 send err={:?}", err);
                net_cmd_recover_client("net_tcp6_send_err");
                return;
            }
        }
        net_wait_tick();
    }

    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let recv_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    let mut recv_len: Option<usize> = None;
    loop {
        if orchestrator::monotonic_ms() >= recv_deadline {
            crate::shell::commands::fail_said("[net] tcp6 recv timeout\n");
            crate::serial_println!("[SHELL] net tcp6 recv timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp6_recv_timeout");
            log_input_snapshot("net_tcp6_recv_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp6_recv_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_recv_v1(sock_id, &mut buf),
            NetSockMode::V0 => net_socket_resolve::tcp_recv(sock_id, &mut buf),
        };
        match res {
            Ok(n) => {
                recv_len = Some(n);
                break;
            }
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp6_recv");
            }
            Err(Error::IOError) => {
                crate::shell::commands::fail_said("[net] tcp6 recv failed\n");
                crate::serial_println!("[SHELL] net tcp6 recv err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp6_recv_ioerr");
                break;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tcp6 recv failed\n");
                crate::serial_println!("[SHELL] net tcp6 recv err={:?}", err);
                break;
            }
        }
        net_wait_tick();
    }

    let close_deadline = orchestrator::monotonic_ms().saturating_add(timeout_ms / 2);
    loop {
        if orchestrator::monotonic_ms() >= close_deadline {
            crate::serial_println!("[SHELL] net tcp6 close timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tcp6_close_timeout");
            log_input_snapshot("net_tcp6_close_timeout");
            net_cmd_recover_client("net_tcp6_close_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tcp6_close_init")
        {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_resolve::tcp_close_v1(sock_id),
            NetSockMode::V0 => net_socket_resolve::tcp_close(sock_id),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tcp6_close");
            }
            Err(Error::IOError) => {
                crate::serial_println!("[SHELL] net tcp6 close err={:?}", Error::IOError);
                net_cmd_recover_client("net_tcp6_close_ioerr");
                break;
            }
            Err(err) => {
                crate::serial_println!("[SHELL] net tcp6 close err={:?}", err);
                net_cmd_recover_client("net_tcp6_close_err");
                break;
            }
        }
        net_wait_tick();
    }

    if let Some(n) = recv_len {
        framebuffer::write_str("[net] tcp6 ok rx=");
        write_dec_u32(n as u32);
        framebuffer::write_char('\n');
        crate::serial_println!(
            "[SHELL] net tcp6 ok ip={} port={} rx_len={}",
            ip_str,
            dst_port,
            n
        );
    }
}
