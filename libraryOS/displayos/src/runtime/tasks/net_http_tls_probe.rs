use kagiroi_compat_rt::net_socket as net_socket_http;

pub(crate) fn net_cmd_tcp_host(
    boot_info_ptr: *const BootInfo,
    host: &str,
    dst_port: u16,
    payload: &[u8],
) {
    let resolved = net_resolve_with_retry(
        boot_info_ptr,
        host,
        "tcp-host resolve",
        "net tcp-host resolve",
        "net_tcp_host_resolve_timeout",
        NET_CMD_TIMEOUT_EXT_MS,
    );
    let Some((dst_ip, _ttl)) = resolved else {
        return;
    };
    framebuffer::write_str("[net] tcp-host ip=");
    write_ipv4_to_fb(dst_ip);
    framebuffer::write_char('\n');
    crate::serial_println!(
        "[SHELL] net tcp-host resolved host={} ip={}.{}.{}.{} port={}",
        host,
        dst_ip[0],
        dst_ip[1],
        dst_ip[2],
        dst_ip[3],
        dst_port
    );
    net_cmd_tcp(
        boot_info_ptr,
        dst_ip,
        dst_port,
        payload,
        NET_CMD_TIMEOUT_EXT_MS,
    );
}

pub(crate) fn net_cmd_tcp_host6(
    boot_info_ptr: *const BootInfo,
    host: &str,
    dst_port: u16,
    payload: &[u8],
) {
    let resolved = net_resolve6_with_retry(
        boot_info_ptr,
        host,
        "tcp-host6 resolve",
        "net tcp-host6 resolve",
        "net_tcp_host6_resolve_timeout",
        NET_CMD_TIMEOUT_EXT_MS,
    );
    let Some((dst_ip, _ttl)) = resolved else {
        return;
    };
    framebuffer::write_str("[net] tcp-host6 ip=");
    write_ipv6_to_fb(dst_ip);
    framebuffer::write_char('\n');
    let ip_str = format_ipv6(dst_ip);
    crate::serial_println!(
        "[SHELL] net tcp-host6 resolved host={} ip={} port={}",
        host,
        ip_str,
        dst_port
    );
    net_cmd_tcp6(
        boot_info_ptr,
        dst_ip,
        dst_port,
        payload,
        NET_CMD_TIMEOUT_EXT_MS,
    );
}

fn parse_http_status_line(bytes: &[u8]) -> (Option<u16>, String) {
    if bytes.is_empty() {
        return (None, String::new());
    }
    let mut line_end = bytes.len();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            line_end = idx;
            break;
        }
    }
    let mut line = &bytes[..line_end];
    if line.last() == Some(&b'\r') {
        line = &line[..line.len().saturating_sub(1)];
    }
    let mut status_code: Option<u16> = None;
    if line.starts_with(b"HTTP/") {
        if let Some(space) = line.iter().position(|&b| b == b' ') {
            if line.len() >= space + 4 {
                let code = &line[space + 1..space + 4];
                if code.iter().all(|b| b.is_ascii_digit()) {
                    status_code = Some(
                        ((code[0] - b'0') as u16) * 100
                            + ((code[1] - b'0') as u16) * 10
                            + ((code[2] - b'0') as u16),
                    );
                }
            }
        }
    }
    let mut line_str = String::new();
    for &b in line.iter().take(96) {
        let ch = if b.is_ascii_graphic() || b == b' ' {
            b as char
        } else {
            '?'
        };
        line_str.push(ch);
    }
    (status_code, line_str)
}

fn build_http_get_request(host: &str, path: &str) -> Option<String> {
    if host.is_empty() {
        return None;
    }
    let mut request = String::new();
    request.push_str("GET ");
    if path.starts_with('/') {
        request.push_str(path);
    } else {
        request.push('/');
        request.push_str(path);
    }
    request.push_str(" HTTP/1.1\r\nHost: ");
    request.push_str(host);
    request.push_str("\r\nUser-Agent: kagiroi\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    if request.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
        None
    } else {
        Some(request)
    }
}

pub(crate) fn net_cmd_http(boot_info_ptr: *const BootInfo, host: &str, path: &str) {
    let (name, port) = match host.rsplit_once(':') {
        Some((name, port)) => match port.parse::<u16>() {
            Ok(port) if port != 0 && !name.is_empty() => (name, port),
            _ => {
                framebuffer::write_str("usage: net http <host[:port]> [path]\n");
                return;
            }
        },
        None => (host, 80),
    };
    let dst_ip = if let Ok(literal) = name.parse::<core::net::Ipv4Addr>() {
        literal.octets()
    } else {
        let Some((ip, _)) = net_resolve_with_retry(
            boot_info_ptr,
            name,
            "http resolve",
            "net http resolve",
            "net_http_resolve_timeout",
            NET_CMD_TIMEOUT_EXT_MS,
        ) else {
            return;
        };
        ip
    };
    let Some(request) = build_http_get_request(host, path) else {
        crate::shell::commands::fail_said("[net] http request too large\n");
        crate::serial_println!(
            "[SHELL] net http request too large host={} len={}",
            host,
            host.len() + path.len()
        );
        return;
    };

    let _ = spawn_network_if_needed("net_http");
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS);
    let mut last_err: Option<Error> = None;
    let sock_id = loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] http connect timeout\n");
            crate::serial_println!(
                "[SHELL] net http connect timeout host={} ip={}.{}.{}.{} err={:?}",
                host,
                dst_ip[0],
                dst_ip[1],
                dst_ip[2],
                dst_ip[3],
                last_err
            );
            log_net_sock_snapshot_v1("net_http_connect_timeout");
            log_input_snapshot("net_http_connect_timeout");
            net_cmd_recover_client("net_http_connect_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_open_v1(dst_ip, port),
            NetSockMode::V0 => net_socket_http::tcp_open(dst_ip, port),
        };
        match res {
            Ok(sock) => break sock,
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_http_open");
            }
            Err(err) => {
                // Refused or unreachable: the socket's end, not the client's.
                crate::shell::commands::fail_said("[net] http connect failed\n");
                net_http_socket_failed("connect", err);
                return;
            }
        }
        net_wait_tick();
    };

    let send_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 2);
    loop {
        if orchestrator::monotonic_ms() >= send_deadline {
            crate::shell::commands::fail_said("[net] http send timeout\n");
            crate::serial_println!("[SHELL] net http send timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_http_send_timeout");
            log_input_snapshot("net_http_send_timeout");
            net_cmd_recover_client("net_http_send_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http_send_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_send_v1(sock_id, request.as_bytes()),
            NetSockMode::V0 => net_socket_http::tcp_send(sock_id, request.as_bytes()),
        };
        match res {
            Ok(()) => break,
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_http_send");
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] http send failed\n");
                if !net_http_socket_failed("send", err) {
                    net_http_close(boot_info_ptr, sock_id);
                }
                return;
            }
        }
        net_wait_tick();
    }

    // The answer: as much as `NET_HTTP_MAX_ANSWER` takes. The end is the
    // peer's close (`Ok(0)` from NetworkOS), a socket error after some bytes,
    // or a pause after some bytes. A socket's own failure (refused, reset,
    // closed) leaves the client to the next command and the network heartbeat
    // (`net_http_socket_failed`); only a client that is no longer ready is
    // reset, as before.
    let mut buf = alloc::vec![0u8; NET_HTTP_MAX_ANSWER];
    let recv_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 2);
    let mut total = 0usize;
    let mut last_progress_ms = orchestrator::monotonic_ms();
    let mut end = HttpEnd::Pause;
    loop {
        let now_ms = orchestrator::monotonic_ms();
        if total > 0 && now_ms.wrapping_sub(last_progress_ms) >= 750 {
            end = HttpEnd::Pause;
            break;
        }
        if now_ms >= recv_deadline {
            end = HttpEnd::Timeout;
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http_recv_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let mut chunk = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_recv_v1(sock_id, &mut chunk),
            NetSockMode::V0 => net_socket_http::tcp_recv(sock_id, &mut chunk),
        };
        match res {
            Ok(0) => {
                // NetworkOS answers 0 only for the peer's close (no data is
                // EAGAIN): the answer is complete.
                end = HttpEnd::Closed;
                break;
            }
            Ok(n) => {
                let copy = n.min(buf.len() - total);
                buf[total..total + copy].copy_from_slice(&chunk[..copy]);
                total += copy;
                last_progress_ms = now_ms;
                if total >= buf.len() {
                    end = HttpEnd::Full;
                    break;
                }
            }
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_http_recv");
            }
            Err(err) => {
                last_err = Some(err);
                end = HttpEnd::Failed(err);
                break;
            }
        }
        net_wait_tick();
    }
    let client_lost = match end {
        HttpEnd::Failed(err) => net_http_socket_failed("recv", err),
        _ => false,
    };
    if !client_lost {
        net_http_close(boot_info_ptr, sock_id);
    }
    crate::serial_println!(
        "[SHELL] net http end={} rx_len={} last_err={:?} client_reset={}",
        end.word(),
        total,
        last_err,
        u8::from(client_lost)
    );
    if total == 0 {
        crate::shell::commands::fail_said(match end {
            HttpEnd::Closed => "[net] http: the peer closed without an answer\n",
            HttpEnd::Timeout => "[net] http recv timeout\n",
            _ => "[net] http recv failed\n",
        });
        if matches!(end, HttpEnd::Timeout) {
            log_net_sock_snapshot_v1("net_http_recv_timeout");
        }
        return;
    }
    let answer = &buf[..total];
    let (status_code, line_str) = parse_http_status_line(answer);
    if let Some(code) = status_code {
        framebuffer::write_str("[net] http status=");
        write_dec_u32(code as u32);
        framebuffer::write_char('\n');
    } else {
        framebuffer::write_str("[net] http ok rx=");
        write_dec_u32(total as u32);
        framebuffer::write_char('\n');
    }
    let body = http_answer::http_body(answer);
    framebuffer::write_str(&body);
    if matches!(end, HttpEnd::Full) {
        framebuffer::write_str("[net] http: only the first bytes are shown\n");
    }
    crate::serial_println!(
        "[SHELL] net http ok host={} ip={}.{}.{}.{} status={} rx_len={} body_len={} line={}",
        host,
        dst_ip[0],
        dst_ip[1],
        dst_ip[2],
        dst_ip[3],
        status_code.unwrap_or(0),
        total,
        body.len(),
        line_str
    );
}

/// How much of an answer `net http` keeps.
const NET_HTTP_MAX_ANSWER: usize = 16 * 1024;
/// How long `net http` waits for its socket to close before it leaves it to
/// NetworkOS (the socket is gone once the peer closed it).
const NET_HTTP_CLOSE_MS: u64 = 2_000;

/// How the answer of `net http` ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HttpEnd {
    Closed,
    Pause,
    Full,
    Timeout,
    Failed(Error),
}

impl HttpEnd {
    fn word(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Pause => "pause",
            Self::Full => "full",
            Self::Timeout => "timeout",
            Self::Failed(_) => "failed",
        }
    }
}

/// A socket call of `net http` failed with `err`. A refused, reset or closed
/// socket comes back as `IOError` while the client stays ready: that is the
/// socket's end, and resetting the client would also fail the network
/// heartbeat (the Orchestrator goes to degraded, `network_heartbeat_fail_closed`).
/// Only a client that is no longer ready is reset. Returns whether it was.
fn net_http_socket_failed(what: &str, err: Error) -> bool {
    let ready = matches!(net_socket_http::is_client_ready_v1(), Ok(true));
    crate::serial_println!(
        "[SHELL] net http {} err={:?} client_ready={}",
        what,
        err,
        u8::from(ready)
    );
    // The client's rings as they are (the errno itself stays in linux_compat).
    log_net_sock_snapshot_v1("net_http_socket_failed");
    if !ready {
        net_cmd_recover_client("net_http_client_lost");
    }
    !ready
}

/// Closes the socket of `net http`, briefly: a socket NetworkOS no longer
/// knows (`NotFound`, the peer closed and it was released) or one that fails
/// to close is left as it is.
fn net_http_close(boot_info_ptr: *const BootInfo, sock_id: u32) {
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_HTTP_CLOSE_MS);
    loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::serial_println!("[SHELL] net http close left to NetworkOS sock={}", sock_id);
            return;
        }
        let Ok(mode) = net_init_client_mode_with_retry(boot_info_ptr, 200, "net_http_close_init")
        else {
            net_wait_tick();
            continue;
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_close_v1(sock_id),
            NetSockMode::V0 => net_socket_http::tcp_close(sock_id),
        };
        match res {
            Ok(()) | Err(Error::NotFound) => return,
            Err(Error::WouldBlock) => request_network_progress("net_http_close"),
            Err(err) => {
                crate::serial_println!("[SHELL] net http close err={:?} sock={}", err, sock_id);
                return;
            }
        }
        net_wait_tick();
    }
}

pub(crate) fn net_cmd_http6(boot_info_ptr: *const BootInfo, host: &str, path: &str) {
    let resolved = net_resolve6_with_retry(
        boot_info_ptr,
        host,
        "http6 resolve",
        "net http6 resolve",
        "net_http6_resolve_timeout",
        NET_CMD_TIMEOUT_EXT_MS,
    );
    let Some((dst_ip, _ttl)) = resolved else {
        return;
    };
    let ip_str = format_ipv6(dst_ip);
    let Some(request) = build_http_get_request(host, path) else {
        crate::shell::commands::fail_said("[net] http6 request too large\n");
        crate::serial_println!(
            "[SHELL] net http6 request too large host={} len={}",
            host,
            host.len() + path.len()
        );
        return;
    };

    let _ = spawn_network_if_needed("net_http6");
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS);
    let mut last_err: Option<Error> = None;
    let sock_id = loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] http6 connect timeout\n");
            crate::serial_println!(
                "[SHELL] net http6 connect timeout host={} ip={} err={:?}",
                host,
                ip_str,
                last_err
            );
            log_net_sock_snapshot_v1("net_http6_connect_timeout");
            log_input_snapshot("net_http6_connect_timeout");
            net_cmd_recover_client("net_http6_connect_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http6_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_open_v6_v1(dst_ip, 80),
            NetSockMode::V0 => net_socket_http::tcp_open_v6(dst_ip, 80),
        };
        match res {
            Ok(sock) => break sock,
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_http6_open");
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] http6 connect failed\n");
                crate::serial_println!("[SHELL] net http6 connect err={:?}", err);
                net_cmd_recover_client("net_http6_connect_err");
                return;
            }
        }
        net_wait_tick();
    };

    let send_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 2);
    loop {
        if orchestrator::monotonic_ms() >= send_deadline {
            crate::shell::commands::fail_said("[net] http6 send timeout\n");
            crate::serial_println!("[SHELL] net http6 send timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_http6_send_timeout");
            log_input_snapshot("net_http6_send_timeout");
            net_cmd_recover_client("net_http6_send_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http6_send_init")
        {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_send_v1(sock_id, request.as_bytes()),
            NetSockMode::V0 => net_socket_http::tcp_send(sock_id, request.as_bytes()),
        };
        match res {
            Ok(()) => break,
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_http6_send");
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] http6 send failed\n");
                crate::serial_println!("[SHELL] net http6 send err={:?}", err);
                net_cmd_recover_client("net_http6_send_err");
                return;
            }
        }
        net_wait_tick();
    }

    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let recv_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 2);
    let mut recv_len: Option<usize> = None;
    let mut total = 0usize;
    let mut last_progress_ms = orchestrator::monotonic_ms();
    loop {
        let now_ms = orchestrator::monotonic_ms();
        if total > 0 && now_ms.wrapping_sub(last_progress_ms) >= 750 {
            recv_len = Some(total);
            break;
        }
        if orchestrator::monotonic_ms() >= recv_deadline {
            if total == 0 {
                crate::shell::commands::fail_said("[net] http6 recv timeout\n");
                crate::serial_println!("[SHELL] net http6 recv timeout sock={}", sock_id);
                log_net_sock_snapshot_v1("net_http6_recv_timeout");
                log_input_snapshot("net_http6_recv_timeout");
                net_cmd_recover_client("net_http6_recv_timeout");
            } else {
                recv_len = Some(total);
            }
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http6_recv_init")
        {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => {
                let mut chunk = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                match net_socket_http::tcp_recv_v1(sock_id, &mut chunk) {
                    Ok(n) => {
                        if n > 0 {
                            let copy = core::cmp::min(n, buf.len().saturating_sub(total));
                            buf[total..total + copy].copy_from_slice(&chunk[..copy]);
                            total += copy;
                            last_progress_ms = now_ms;
                            if total >= buf.len() {
                                recv_len = Some(total);
                                break;
                            }
                        }
                        Ok(n)
                    }
                    Err(err) => Err(err),
                }
            }
            NetSockMode::V0 => {
                let mut chunk = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                match net_socket_http::tcp_recv(sock_id, &mut chunk) {
                    Ok(n) => {
                        if n > 0 {
                            let copy = core::cmp::min(n, buf.len().saturating_sub(total));
                            buf[total..total + copy].copy_from_slice(&chunk[..copy]);
                            total += copy;
                            last_progress_ms = now_ms;
                            if total >= buf.len() {
                                recv_len = Some(total);
                                break;
                            }
                        }
                        Ok(n)
                    }
                    Err(err) => Err(err),
                }
            }
        };
        match res {
            Ok(n) => {
                if n == 0 {
                    if total > 0 {
                        recv_len = Some(total);
                        break;
                    }
                    request_network_progress("net_http6_recv");
                }
            }
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_http6_recv");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] http6 recv fail-closed\n");
                crate::serial_println!("[SHELL] net http6 recv ioerr");
                net_cmd_recover_client("net_http6_recv_ioerr");
                break;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] http6 recv failed\n");
                crate::serial_println!("[SHELL] net http6 recv err={:?}", err);
                break;
            }
        }
        net_wait_tick();
    }

    let close_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 2);
    loop {
        if orchestrator::monotonic_ms() >= close_deadline {
            crate::serial_println!("[SHELL] net http6 close timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_http6_close_timeout");
            log_input_snapshot("net_http6_close_timeout");
            net_cmd_recover_client("net_http6_close_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_http6_close_init")
        {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_close_v1(sock_id),
            NetSockMode::V0 => net_socket_http::tcp_close(sock_id),
        };
        match res {
            Ok(()) => break,
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                last_err = Some(Error::WouldBlock);
                request_network_progress("net_http6_close");
            }
            Err(err) => {
                crate::serial_println!("[SHELL] net http6 close err={:?}", err);
                net_cmd_recover_client("net_http6_close_err");
                break;
            }
        }
        net_wait_tick();
    }

    let Some(n) = recv_len else {
        return;
    };
    if n == 0 {
        crate::shell::commands::fail_said("[net] http6 recv empty\n");
        crate::serial_println!("[SHELL] net http6 recv empty host={}", host);
        return;
    }
    let (status_code, line_str) = parse_http_status_line(&buf[..n]);
    if let Some(code) = status_code {
        framebuffer::write_str("[net] http6 status=");
        write_dec_u32(code as u32);
        framebuffer::write_char('\n');
        crate::serial_println!(
            "[SHELL] net http6 ok host={} ip={} status={} line={}",
            host,
            ip_str,
            code,
            line_str
        );
    } else {
        framebuffer::write_str("[net] http6 ok rx=");
        write_dec_u32(n as u32);
        framebuffer::write_char('\n');
        crate::serial_println!(
            "[SHELL] net http6 ok host={} ip={} rx_len={} line={}",
            host,
            ip_str,
            n,
            line_str
        );
    }
}

#[derive(Clone, Copy)]
enum TlsTargetAddr {
    V4([u8; 4]),
    V6([u8; 16]),
}

fn net_cmd_tls_probe(boot_info_ptr: *const BootInfo, host: &str, port: u16, target: TlsTargetAddr) {
    // No encrypted session follows this capability probe.
    let seed = orchestrator::monotonic_ms() ^ ui_runtime::rdtsc();
    let nonce = core::array::from_fn(|i| {
        ((seed >> ((i % 8) * 8)) as u8).wrapping_add((i as u8).wrapping_mul(17))
    });
    let Some(client_hello) =
        tls_retry_probe::client_hello(host, nonce, abi::net::NET_SOCK_MAX_PAYLOAD)
    else {
        crate::shell::commands::fail_said("[net] tls clienthello too large\n");
        crate::serial_println!(
            "[SHELL] net tls clienthello too large host={} len={}",
            host,
            host.len()
        );
        return;
    };
    let target_str = match target {
        TlsTargetAddr::V4(ip) => {
            let mut s = String::new();
            let _ = write!(s, "{}.{}.{}.{}", ip[0], ip[1], ip[2], ip[3]);
            s
        }
        TlsTargetAddr::V6(ip) => format_ipv6(ip),
    };

    let _ = spawn_network_if_needed("net_tls");
    let deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS);
    let mut last_err: Option<Error> = None;
    let sock_id = loop {
        if orchestrator::monotonic_ms() >= deadline {
            crate::shell::commands::fail_said("[net] tls connect timeout\n");
            crate::serial_println!(
                "[SHELL] net tls connect timeout host={} ip={} port={} err={:?}",
                host,
                target_str,
                port,
                last_err
            );
            log_net_sock_snapshot_v1("net_tls_connect_timeout");
            log_input_snapshot("net_tls_connect_timeout");
            net_cmd_recover_client("net_tls_connect_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tls_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match (mode, target) {
            (NetSockMode::V1, TlsTargetAddr::V4(ip)) => net_socket_http::tcp_open_v1(ip, port),
            (NetSockMode::V0, TlsTargetAddr::V4(ip)) => net_socket_http::tcp_open(ip, port),
            (NetSockMode::V1, TlsTargetAddr::V6(ip)) => net_socket_http::tcp_open_v6_v1(ip, port),
            (NetSockMode::V0, TlsTargetAddr::V6(ip)) => net_socket_http::tcp_open_v6(ip, port),
        };
        match res {
            Ok(sock) => break sock,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tls_open");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] tls connect fail-closed\n");
                crate::serial_println!("[SHELL] net tls connect ioerr");
                net_cmd_recover_client("net_tls_connect_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tls connect failed\n");
                crate::serial_println!("[SHELL] net tls connect err={:?}", err);
                return;
            }
        }
        net_wait_tick();
    };

    let send_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 3);
    loop {
        if orchestrator::monotonic_ms() >= send_deadline {
            crate::shell::commands::fail_said("[net] tls send timeout\n");
            crate::serial_println!("[SHELL] net tls send timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tls_send_timeout");
            log_input_snapshot("net_tls_send_timeout");
            net_cmd_recover_client("net_tls_send_timeout");
            return;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tls_send_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_send_v1(sock_id, client_hello.as_slice()),
            NetSockMode::V0 => net_socket_http::tcp_send(sock_id, client_hello.as_slice()),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tls_send");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] tls send fail-closed\n");
                crate::serial_println!("[SHELL] net tls send ioerr");
                net_cmd_recover_client("net_tls_send_ioerr");
                return;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tls send failed\n");
                crate::serial_println!("[SHELL] net tls send err={:?}", err);
                return;
            }
        }
        net_wait_tick();
    }

    let mut recv_buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let mut received = 0usize;
    let recv_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 3);
    let recv_len = loop {
        if orchestrator::monotonic_ms() >= recv_deadline {
            crate::shell::commands::fail_said("[net] tls recv timeout\n");
            crate::serial_println!("[SHELL] net tls recv timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tls_recv_timeout");
            log_input_snapshot("net_tls_recv_timeout");
            net_cmd_recover_client("net_tls_recv_timeout");
            break None;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tls_recv_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_recv_v1(sock_id, &mut recv_buf[received..]),
            NetSockMode::V0 => net_socket_http::tcp_recv(sock_id, &mut recv_buf[received..]),
        };
        match res {
            Ok(0) => break Some(received),
            Ok(n) => {
                received += n.min(recv_buf.len() - received);
                if received == recv_buf.len()
                    || (received >= 5
                        && received
                            >= 5 + usize::from(u16::from_be_bytes([recv_buf[3], recv_buf[4]])))
                {
                    break Some(received);
                }
            }
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tls_recv");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::shell::commands::fail_said("[net] tls recv fail-closed\n");
                crate::serial_println!("[SHELL] net tls recv ioerr");
                net_cmd_recover_client("net_tls_recv_ioerr");
                break None;
            }
            Err(err) => {
                crate::shell::commands::fail_said("[net] tls recv failed\n");
                crate::serial_println!("[SHELL] net tls recv err={:?}", err);
                break None;
            }
        }
        net_wait_tick();
    };

    let close_deadline = orchestrator::monotonic_ms().saturating_add(NET_CMD_TIMEOUT_EXT_MS / 3);
    loop {
        if orchestrator::monotonic_ms() >= close_deadline {
            crate::serial_println!("[SHELL] net tls close timeout sock={}", sock_id);
            log_net_sock_snapshot_v1("net_tls_close_timeout");
            log_input_snapshot("net_tls_close_timeout");
            net_cmd_recover_client("net_tls_close_timeout");
            break;
        }
        let mode = match net_init_client_mode_with_retry(boot_info_ptr, 500, "net_tls_close_init") {
            Ok(mode) => mode,
            Err(err) => {
                last_err = Some(err);
                net_wait_tick();
                continue;
            }
        };
        let res = match mode {
            NetSockMode::V1 => net_socket_http::tcp_close_v1(sock_id),
            NetSockMode::V0 => net_socket_http::tcp_close(sock_id),
        };
        match res {
            Ok(()) => break,
            Err(err) if net_cmd_error_is_retryable(err) => {
                last_err = Some(err);
                request_network_progress("net_tls_close");
            }
            Err(Error::IOError) => {
                last_err = Some(Error::IOError);
                crate::serial_println!("[SHELL] net tls close ioerr");
                net_cmd_recover_client("net_tls_close_ioerr");
                break;
            }
            Err(err) => {
                crate::serial_println!("[SHELL] net tls close err={:?}", err);
                break;
            }
        }
        net_wait_tick();
    }

    let Some(n) = recv_len else {
        return;
    };
    if n == 0 {
        crate::shell::commands::fail_said("[net] tls recv empty\n");
        crate::serial_println!("[SHELL] net tls recv empty host={}", host);
        return;
    }
    let record_type = recv_buf[0];
    let version = if n >= 3 {
        u16::from_be_bytes([recv_buf[1], recv_buf[2]])
    } else {
        0
    };
    let hs_type = if record_type == 0x16 && n >= 6 {
        Some(recv_buf[5])
    } else {
        None
    };

    match tls_retry_probe::requested_group(&recv_buf[..n]) {
        Some(tls_retry_probe::Group::Hybrid) => framebuffer::write_str(
            "[net] TLS 1.3 peer requested X25519MLKEM768 (unauthenticated probe)\n",
        ),
        Some(tls_retry_probe::Group::MlKem1024) => framebuffer::write_str(
            "[net] TLS 1.3 peer requested ML-KEM-1024 (unauthenticated probe)\n",
        ),
        None if record_type == 0x15 => framebuffer::write_str("[net] tls alert\n"),
        None => framebuffer::write_str("[net] ML-KEM support unconfirmed\n"),
    }
    crate::serial_println!(
        "[SHELL] net tls host={} ip={} port={} record=0x{:02x} ver=0x{:04x} hs={:?} len={} err={:?}",
        host,
        target_str,
        port,
        record_type,
        version,
        hs_type,
        n,
        last_err
    );
}
