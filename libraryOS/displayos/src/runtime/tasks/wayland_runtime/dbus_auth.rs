// Shared runtime auth parser body, also compiled by the host integration
// harness with explicit Client/constant/log stubs. No socket/clock policy.
fn dbus_take_line(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut idx = 0usize;
    while idx < buf.len() {
        if buf[idx] == b'\n' {
            let mut line_end = idx;
            if line_end > 0 && buf[line_end - 1] == b'\r' {
                line_end = line_end.saturating_sub(1);
            }
            let mut line = buf.drain(..idx + 1).collect::<Vec<u8>>();
            line.truncate(line_end);
            if !line.is_empty() && line[0] == 0 {
                line.remove(0);
            }
            return Some(line);
        }
        idx = idx.saturating_add(1);
    }
    None
}

fn process_dbus_auth_with_observer(
    client: &mut DbusClient,
    mut auth_external_accepted: impl FnMut(u32),
) -> bool {
    while client.auth_state != DbusAuthState::Ready {
        while matches!(client.recv_buf.first(), Some(0)) {
            // AF_UNIX D-Bus auth may deliver the credential NUL byte separately
            // before the first CRLF-terminated AUTH line.
            client.recv_buf.drain(..1);
        }
        let Some(line) = dbus_take_line(&mut client.recv_buf) else {
            break;
        };
        if line.is_empty() {
            continue;
        }
        crate::serial_println!(
            "[WAYLAND][DBUS] auth line fd={} state={} line={}",
            client.fd,
            match client.auth_state {
                DbusAuthState::AwaitAuth => "await_auth",
                DbusAuthState::AwaitData => "await_data",
                DbusAuthState::AwaitBegin => "await_begin",
                DbusAuthState::Ready => "ready",
            },
            core::str::from_utf8(line.as_slice()).unwrap_or("<bin>")
        );
        let line_text = core::str::from_utf8(line.as_slice()).unwrap_or("");
        let mut words = line_text.split_ascii_whitespace();
        let cmd = words.next().unwrap_or("");
        let arg1 = words.next().unwrap_or("");
        let arg2 = words.next().unwrap_or("");
        let auth_any = cmd == "AUTH";
        let auth_external = auth_any && arg1 == "EXTERNAL";
        let auth_external_with_initial = auth_external && !arg2.is_empty();
        let auth_external_need_data = auth_external && arg2.is_empty();
        let before_auth = client.auth_state;
        match client.auth_state {
            DbusAuthState::AwaitAuth => {
                if auth_external_with_initial {
                    // AUTH EXTERNAL with initial response: accept immediately.
                    client.sendq.extend_from_slice(DBUS_AUTH_OK_LINE);
                    client.auth_state = DbusAuthState::AwaitBegin;
                } else if auth_external_need_data {
                    // GLib/GDBus often sends AUTH EXTERNAL without an initial response.
                    // Ask for it via DATA to complete the SASL EXTERNAL exchange.
                    client.sendq.extend_from_slice(DBUS_AUTH_DATA_LINE);
                    client.auth_state = DbusAuthState::AwaitData;
                } else if auth_any {
                    // Query for supported mechanisms.
                    client.sendq.extend_from_slice(DBUS_AUTH_REJECTED_LINE);
                } else if line.as_slice() == b"BEGIN" {
                    client.auth_state = DbusAuthState::Ready;
                    wayland_log!(
                        "[WAYLAND][DBUS] auth ready fd={} unique={}",
                        client.fd,
                        client.unique_name().as_str()
                    );
                } else {
                    client.sendq.extend_from_slice(DBUS_AUTH_REJECTED_LINE);
                }
            }
            DbusAuthState::AwaitData => {
                if cmd == "DATA" {
                    client.sendq.extend_from_slice(DBUS_AUTH_OK_LINE);
                    client.auth_state = DbusAuthState::AwaitBegin;
                } else if cmd == "CANCEL" {
                    client.sendq.extend_from_slice(DBUS_AUTH_REJECTED_LINE);
                    client.auth_state = DbusAuthState::AwaitAuth;
                } else if auth_external_with_initial || auth_external_need_data {
                    client.sendq.extend_from_slice(DBUS_AUTH_OK_LINE);
                    client.auth_state = DbusAuthState::AwaitBegin;
                } else if auth_any {
                    client.sendq.extend_from_slice(DBUS_AUTH_REJECTED_LINE);
                    client.auth_state = DbusAuthState::AwaitAuth;
                } else {
                    client.sendq.extend_from_slice(DBUS_AUTH_ERROR_LINE);
                }
            }
            DbusAuthState::AwaitBegin => {
                if line.as_slice() == b"NEGOTIATE_UNIX_FD" {
                    if DBUS_AUTH_REJECT_UNIX_FD_NEGOTIATION {
                        client.unix_fd_negotiated = false;
                        client.sendq.extend_from_slice(DBUS_AUTH_ERROR_LINE);
                        wayland_log!(
                            "[WAYLAND][DBUS] auth reply fd={} line=ERROR_UNIX_FD",
                            client.fd
                        );
                    } else {
                        // D-Bus SASL extension: enable passing SCM_RIGHTS with D-Bus messages.
                        client.unix_fd_negotiated = true;
                        client.sendq.extend_from_slice(DBUS_AUTH_AGREE_UNIX_FD_LINE);
                        wayland_log!(
                            "[WAYLAND][DBUS] auth reply fd={} line=AGREE_UNIX_FD",
                            client.fd
                        );
                    }
                } else if line.as_slice() == b"BEGIN" {
                    client.auth_state = DbusAuthState::Ready;
                    wayland_log!(
                        "[WAYLAND][DBUS] auth ready fd={} unique={}",
                        client.fd,
                        client.unique_name().as_str()
                    );
                } else if auth_external_with_initial {
                    client.sendq.extend_from_slice(DBUS_AUTH_OK_LINE);
                } else if auth_external_need_data {
                    client.sendq.extend_from_slice(DBUS_AUTH_DATA_LINE);
                    client.auth_state = DbusAuthState::AwaitData;
                } else if auth_any || line.as_slice() == b"CANCEL" {
                    client.sendq.extend_from_slice(DBUS_AUTH_REJECTED_LINE);
                } else {
                    client.sendq.extend_from_slice(DBUS_AUTH_ERROR_LINE);
                }
            }
            DbusAuthState::Ready => break,
        }
        if before_auth == DbusAuthState::AwaitAuth
            && auth_external
            && matches!(
                client.auth_state,
                DbusAuthState::AwaitData | DbusAuthState::AwaitBegin
            )
        {
            auth_external_accepted(client.peer_pid);
        }
    }
    true
}
