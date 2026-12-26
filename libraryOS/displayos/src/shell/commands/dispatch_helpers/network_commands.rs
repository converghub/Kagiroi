/// How `net` is used.
const NET_FORMS: &str = "status [max_entries]
net dhcp
net resolve <name> | net resolve6 <name>
net dns-override <ip> <port> | net dns-override off
net tcp <ip> <port> <payload> | net tcp6 <ip6> <port> <payload>
net tcp-host <host> <port> <payload> | net tcp-host6 <host> <port> <payload>
net http <host[:port]> [path] | net http6 <host> [path]
net tls <host> [port] | net tls6 <host> [port]";

fn dispatch_net_udp_command(c0: &[char], token_buf: &[&[char]], token_count: usize) -> bool {
    if token_eq(c0, "net") {
        if token_count >= 2 && token_eq(token_buf[1], "status") {
            let max_entries = if token_count >= 3 {
                token_parse_usize(token_buf[2]).unwrap_or(DIAG_SNAPSHOT_DEFAULT_ENTRIES)
            } else {
                DIAG_SNAPSHOT_DEFAULT_ENTRIES
            };
            run_net_status(max_entries);
            return true;
        }
        if token_count >= 2 && token_eq(token_buf[1], "dhcp") {
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_dhcp(boot_info_ptr);
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "resolve") {
            let name = match token_to_string::<256>(token_buf[2]) {
                Some(n) => n,
                None => {
                    misused("net", "resolve <name>");
                    return true;
                }
            };
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_resolve(boot_info_ptr, name.as_str());
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "resolve6") {
            let name = match token_to_string::<256>(token_buf[2]) {
                Some(n) => n,
                None => {
                    misused("net", "resolve6 <name>");
                    return true;
                }
            };
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_resolve6(boot_info_ptr, name.as_str());
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "dns-override") {
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            if token_count >= 3 && token_eq(token_buf[2], "off") {
                net_cmd_dns_override(boot_info_ptr, [0, 0, 0, 0], 0);
                return true;
            }
            if token_count >= 4 {
                let ip = match parse_ipv4_token(token_buf[2]) {
                    Some(ip) => ip,
                    None => {
                        misused("net", "dns-override <ip> <port>");
                        return true;
                    }
                };
                let port = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
                if port == 0 {
                    misused("net", "dns-override <ip> <port>");
                    return true;
                }
                net_cmd_dns_override(boot_info_ptr, ip, port);
                return true;
            }
            misused("net", "dns-override <ip> <port> | net dns-override off");
            return true;
        }
        if token_count >= 4 && token_eq(token_buf[1], "tcp") {
            let ip = match parse_ipv4_token(token_buf[2]) {
                Some(ip) => ip,
                None => {
                    misused("net", "tcp <ip> <port> <payload>");
                    return true;
                }
            };
            let port = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
            if port == 0 {
                misused("net", "tcp <ip> <port> <payload>");
                return true;
            }
            let payload = match join_tokens::<512>(&token_buf[4..token_count]) {
                Some(s) => s,
                None => {
                    misused("net", "tcp <ip> <port> <payload>");
                    return true;
                }
            };
            if payload.is_empty() {
                misused("net", "tcp <ip> <port> <payload>");
                return true;
            }
            if payload.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
                fail_said("[net] tcp payload too large\n");
                return true;
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tcp(
                boot_info_ptr,
                ip,
                port,
                payload.as_str().as_bytes(),
                crate::runtime::tasks::NET_CMD_TIMEOUT_MS,
            );
            return true;
        }
        if token_count >= 4 && token_eq(token_buf[1], "tcp6") {
            let ip = match parse_ipv6_token(token_buf[2]) {
                Some(ip) => ip,
                None => {
                    misused("net", "tcp6 <ip6> <port> <payload>");
                    return true;
                }
            };
            let port = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
            if port == 0 {
                misused("net", "tcp6 <ip6> <port> <payload>");
                return true;
            }
            let payload = match join_tokens::<512>(&token_buf[4..token_count]) {
                Some(s) => s,
                None => {
                    misused("net", "tcp6 <ip6> <port> <payload>");
                    return true;
                }
            };
            if payload.is_empty() {
                misused("net", "tcp6 <ip6> <port> <payload>");
                return true;
            }
            if payload.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
                fail_said("[net] tcp6 payload too large\n");
                return true;
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tcp6(
                boot_info_ptr,
                ip,
                port,
                payload.as_str().as_bytes(),
                crate::runtime::tasks::NET_CMD_TIMEOUT_MS,
            );
            return true;
        }
        if token_count >= 4 && token_eq(token_buf[1], "tcp-host") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "tcp-host <host> <port> <payload>");
                    return true;
                }
            };
            let port = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
            if port == 0 {
                misused("net", "tcp-host <host> <port> <payload>");
                return true;
            }
            let payload = match join_tokens::<512>(&token_buf[4..token_count]) {
                Some(s) => s,
                None => {
                    misused("net", "tcp-host <host> <port> <payload>");
                    return true;
                }
            };
            if payload.is_empty() {
                misused("net", "tcp-host <host> <port> <payload>");
                return true;
            }
            if payload.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
                fail_said("[net] tcp-host payload too large\n");
                return true;
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tcp_host(
                boot_info_ptr,
                host.as_str(),
                port,
                payload.as_str().as_bytes(),
            );
            return true;
        }
        if token_count >= 4 && token_eq(token_buf[1], "tcp-host6") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "tcp-host6 <host> <port> <payload>");
                    return true;
                }
            };
            let port = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
            if port == 0 {
                misused("net", "tcp-host6 <host> <port> <payload>");
                return true;
            }
            let payload = match join_tokens::<512>(&token_buf[4..token_count]) {
                Some(s) => s,
                None => {
                    misused("net", "tcp-host6 <host> <port> <payload>");
                    return true;
                }
            };
            if payload.is_empty() {
                misused("net", "tcp-host6 <host> <port> <payload>");
                return true;
            }
            if payload.len() > abi::net::NET_SOCK_MAX_PAYLOAD {
                fail_said("[net] tcp-host6 payload too large\n");
                return true;
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tcp_host6(
                boot_info_ptr,
                host.as_str(),
                port,
                payload.as_str().as_bytes(),
            );
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "http") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "http <host[:port]> [path]");
                    return true;
                }
            };
            let mut path = HString::<256>::new();
            if token_count >= 4 {
                match token_to_string::<256>(token_buf[3]) {
                    Some(p) => path = p,
                    None => {
                        misused("net", "http <host[:port]> [path]");
                        return true;
                    }
                }
            } else {
                let _ = path.push_str("/");
            }
            if path.is_empty() {
                let _ = path.push_str("/");
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_http(boot_info_ptr, host.as_str(), path.as_str());
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "http6") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "http6 <host> [path]");
                    return true;
                }
            };
            let mut path = HString::<256>::new();
            if token_count >= 4 {
                match token_to_string::<256>(token_buf[3]) {
                    Some(p) => path = p,
                    None => {
                        misused("net", "http6 <host> [path]");
                        return true;
                    }
                }
            } else {
                let _ = path.push_str("/");
            }
            if path.is_empty() {
                let _ = path.push_str("/");
            }
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_http6(boot_info_ptr, host.as_str(), path.as_str());
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "tls") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "tls <host> [port]");
                    return true;
                }
            };
            let port = if token_count >= 4 {
                let parsed = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
                if parsed == 0 {
                    misused("net", "tls <host> [port]");
                    return true;
                }
                parsed
            } else {
                443
            };
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tls_host(boot_info_ptr, host.as_str(), port);
            return true;
        }
        if token_count >= 3 && token_eq(token_buf[1], "tls6") {
            let host = match token_to_string::<256>(token_buf[2]) {
                Some(h) => h,
                None => {
                    misused("net", "tls6 <host> [port]");
                    return true;
                }
            };
            let port = if token_count >= 4 {
                let parsed = token_parse_u32(token_buf[3]).unwrap_or(0).clamp(1, 65535) as u16;
                if parsed == 0 {
                    misused("net", "tls6 <host> [port]");
                    return true;
                }
                parsed
            } else {
                443
            };
            let boot_info_ptr = unsafe { display_state_ref().boot_info_ptr };
            if boot_info_ptr.is_null() {
                fail_said("[net] bootinfo unavailable\n");
                return true;
            }
            net_cmd_tls_host6(boot_info_ptr, host.as_str(), port);
            return true;
        }
        misused("net", NET_FORMS);
        return true;
    }
    if token_eq(c0, "udp") {
        if token_count >= 2 && token_eq(token_buf[1], "demo") {
            let port = if token_count >= 3 {
                token_parse_u32(token_buf[2])
                    .unwrap_or(10001)
                    .clamp(1, 65535) as u16
            } else {
                10001
            };
            udp_demo_start(port);
        } else {
            misused("udp", "demo [port]");
        }
        return true;
    }
    false
}
