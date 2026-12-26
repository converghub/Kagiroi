// Same production transport functions compiled by the native socket fixture.
fn stash_dbus_received_fds(client: &mut DbusClient, fds: Vec<i32>) -> bool {
    if fds.is_empty() {
        return true;
    }
    let recv_fds = fds.len();
    let available = DBUS_RX_MAX_FDS.saturating_sub(client.pending_fds.len());
    if recv_fds > available {
        close_received_fds(fds);
        crate::serial_println!(
            "[WAYLAND][DBUS] pending fd overflow fd={} recv_fds={} pending_fds={} max={}",
            client.fd,
            recv_fds,
            client.pending_fds.len(),
            DBUS_RX_MAX_FDS
        );
        return false;
    }
    client.pending_fds.extend(fds);
    true
}

fn flush_dbus_send_queue(client: &mut DbusClient) -> bool {
    flush_dbus_send_queue_with_budget(client, &mut dbus_budget::Budget::new())
}

fn flush_dbus_send_queue_with_budget(
    client: &mut DbusClient,
    budget: &mut dbus_budget::Budget,
) -> bool {
    #[cfg(test)]
    if client.fd < 0 {
        return false;
    }

    while !client.sendq.is_empty() && budget.send() {
        let q_before = client.sendq.len();
        let end = min(client.sendq.len(), dbus_budget::IO_BYTES);
        match unix_socket::send(client.fd, &client.sendq[..end]) {
            Ok(0) => {
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_selected_positive_write(client, 0, end);
                if client.action_trace_pending() {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=flushed serial={} pid={} fd={} wrote=0 q_before={} q_after={} wouldblock=0 err=send_zero",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        q_before,
                        client.sendq.len()
                    );
                }
                crate::serial_println!(
                    "[WAYLAND][DBUS] send returned 0 fd={} q={}",
                    client.fd,
                    client.sendq.len()
                );
                return false;
            }
            Ok(wrote) => {
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_hello_positive_write(client, wrote, end);
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_selected_positive_write(client, wrote, end);
                let q_after = client.sendq.len().saturating_sub(wrote);
                #[cfg(feature = "mac-graphics-workload")]
                if let Some(bytes) = client.sendq.get(..wrote) {
                    mac_observe_dbus(
                        client,
                        4,
                        0,
                        0,
                        "",
                        "",
                        "",
                        &[],
                        bytes,
                        q_before,
                        q_after,
                        wrote,
                        None,
                    );
                }
                if client.srvwire_trace_pending() {
                    let pending_before = client.srvwire_trace_pending_bytes;
                    let drained = min(pending_before as usize, wrote) as u32;
                    client.srvwire_trace_pending_bytes =
                        client.srvwire_trace_pending_bytes.saturating_sub(drained);
                    wayland_log!(
                        "[WAYLAND][DBUS] srvwire phase=flushed kind={} serial={} pid={} fd={} wrote={} q_before={} q_after={} pending_before={} pending_after={} wouldblock=0 err=",
                        dbus_srvwire_trace_kind_label(client.srvwire_trace_kind),
                        client.srvwire_trace_serial,
                        client.srvwire_trace_pid,
                        client.fd,
                        wrote,
                        q_before,
                        q_after,
                        pending_before,
                        client.srvwire_trace_pending_bytes
                    );
                    if client.srvwire_trace_pending_bytes == 0 {
                        client.clear_srvwire_trace();
                    }
                }
                if client.action_trace_pending() {
                    client.action_trace_flushed = true;
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=flushed serial={} pid={} fd={} wrote={} q_before={} q_after={} wouldblock=0 err=",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        wrote,
                        q_before,
                        q_after
                    );
                }
                if client.msg_log_budget != 0 {
                    client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                    wayland_log!(
                        "[WAYLAND][DBUS] send fd={} wrote={} q_before={} q_after={}",
                        client.fd,
                        wrote,
                        q_before,
                        q_before.saturating_sub(wrote)
                    );
                }
                if wrote >= client.sendq.len() {
                    client.sendq.clear();
                } else {
                    client.sendq.drain(..wrote);
                }
            }
            Err(Error::WouldBlock) => {
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_selected_send_signal(client, true);
                if client.srvwire_trace_pending() {
                    wayland_log!(
                        "[WAYLAND][DBUS] srvwire phase=flushed kind={} serial={} pid={} fd={} wrote=0 q_before={} q_after={} pending_before={} pending_after={} wouldblock=1 err=",
                        dbus_srvwire_trace_kind_label(client.srvwire_trace_kind),
                        client.srvwire_trace_serial,
                        client.srvwire_trace_pid,
                        client.fd,
                        q_before,
                        client.sendq.len(),
                        client.srvwire_trace_pending_bytes,
                        client.srvwire_trace_pending_bytes
                    );
                }
                if client.action_trace_pending() {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=flushed serial={} pid={} fd={} wrote=0 q_before={} q_after={} wouldblock=1 err=",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        q_before,
                        client.sendq.len()
                    );
                }
                if client.msg_log_budget != 0 {
                    client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                    wayland_log!(
                        "[WAYLAND][DBUS] send wouldblock fd={} q={}",
                        client.fd,
                        client.sendq.len()
                    );
                }
                break;
            }
            Err(err) => {
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_selected_send_signal(client, false);
                if client.action_trace_pending() {
                    wayland_log!(
                        "[WAYLAND][DBUS] action-wire phase=flushed serial={} pid={} fd={} wrote=0 q_before={} q_after={} wouldblock=0 err={:?}",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        q_before,
                        client.sendq.len(),
                        err
                    );
                }
                crate::serial_println!(
                    "[WAYLAND][DBUS] send err={:?} fd={} q={}",
                    err,
                    client.fd,
                    client.sendq.len()
                );
                return false;
            }
        }
    }
    true
}

fn recv_dbus_data(client: &mut DbusClient, budget: &mut dbus_budget::Budget) -> bool {
    let mut buf = [0u8; DBUS_IO_CHUNK];
    while budget.receive() {
        match unix_socket::recvmsg_with_fds_flags(
            client.fd,
            &mut buf,
            unix_socket::MAX_SCM_RIGHTS_COUNT,
            true,
            true,
        ) {
            Ok((0, fds)) => {
                // Peer closed; ensure any received fds are closed.
                close_received_fds(fds);
                crate::serial_println!(
                    "[WAYLAND][DBUS] peer closed fd={} pending_rx={}",
                    client.fd,
                    client.recv_buf.len()
                );
                return false;
            }
            Ok((read, fds)) => {
                let recv_fds = fds.len();
                if read == 0 {
                    close_received_fds(fds);
                    break;
                }
                #[cfg(feature = "mac-graphics-interaction12")]
                note_dbus_receive_positive(client, read, buf.len());
                if client.action_trace_pending() {
                    client.action_trace_recv_seen = true;
                    wayland_log!(
                        "[WAYLAND][DBUS] action-recv serial={} pid={} fd={} read={} pending_before={} pending_after={} fds={}",
                        client.action_trace_serial,
                        client.action_trace_pid,
                        client.fd,
                        read,
                        client.recv_buf.len(),
                        client.recv_buf.len().saturating_add(read),
                        recv_fds
                    );
                }
                if read > DBUS_RX_MAX.saturating_sub(client.recv_buf.len()) {
                    close_received_fds(fds);
                    return false;
                }
                client.recv_buf.extend_from_slice(&buf[..read]);
                if recv_fds != 0 {
                    // Stash received fds until the next full D-Bus message is parsed.
                    // The message's header field UNIX_FDS (code 9) specifies how many fds to consume.
                    if !stash_dbus_received_fds(client, fds) {
                        return false;
                    }
                    if client.msg_log_budget != 0 {
                        client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                        wayland_log!(
                            "[WAYLAND][DBUS] recv fds fd={} count={} pending_fds={}",
                            client.fd,
                            recv_fds,
                            client.pending_fds.len()
                        );
                    }
                }
                if client.msg_log_budget != 0 {
                    client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                    wayland_log!(
                        "[WAYLAND][DBUS] recv fd={} read={} pending={}",
                        client.fd,
                        read,
                        client.recv_buf.len()
                    );
                }
                if read < buf.len() {
                    break;
                }
            }
            Err(Error::WouldBlock) => break,
            Err(err) => {
                crate::serial_println!("[WAYLAND][DBUS] recv err={:?} fd={}", err, client.fd);
                return false;
            }
        }
    }
    client.recv_buf.len() <= DBUS_RX_MAX
}

struct DbusIncomingMessage {
    msg_type: u8,
    serial: u32,
    header: DbusHeaderFields,
    body: Vec<u8>,
    fds: Vec<i32>,
}

impl Drop for DbusIncomingMessage {
    fn drop(&mut self) {
        for fd in self.fds.drain(..) {
            close_runtime_socket_fd(fd);
        }
    }
}

fn dispatch_dbus_messages_with(
    messages: Vec<DbusIncomingMessage>,
    mut dispatch: impl FnMut(DbusIncomingMessage, bool) -> bool,
) -> bool {
    for message in messages {
        let is_hello = message.msg_type == DBUS_MSG_METHOD_CALL && message.header.member == "Hello";
        if !dispatch(message, is_hello) {
            return false; // the iterator drops and closes every undispatched message.
        }
    }
    true
}

#[derive(Clone, Default)]
struct DbusHeaderFields {
    path: String,
    interface: String,
    member: String,
    error_name: String,
    reply_serial: u32,
    destination: String,
    sender: String,
    signature: String,
    unix_fds: u32,
}

fn process_dbus_messages(
    client: &mut DbusClient,
    pending_messages: &mut Vec<DbusIncomingMessage>,
    budget: &mut dbus_budget::Budget,
) -> bool {
    while budget.message() {
        if !client.post_auth_first_rx_logged && !client.recv_buf.is_empty() {
            client.post_auth_first_rx_logged = true;
            let head = dbus_hex_snippet(client.recv_buf.as_slice(), 64);
            wayland_log!(
                "[WAYLAND][DBUS] first-recv fd={} pending={} head={}",
                client.fd,
                client.recv_buf.len(),
                head.as_str()
            );
        }
        if client.recv_buf.len() < DBUS_HEADER_MIN {
            if !client.recv_buf.is_empty() && client.msg_log_budget != 0 {
                client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                wayland_log!(
                    "[WAYLAND][DBUS] msg wait_header fd={} pending={}",
                    client.fd,
                    client.recv_buf.len()
                );
            }
            return true;
        }
        let endian = client.recv_buf[0];
        let msg_type = client.recv_buf[1];
        let protocol = client.recv_buf[3];
        if endian != b'l' || protocol != DBUS_PROTOCOL_VERSION {
            let head = dbus_hex_snippet(client.recv_buf.as_slice(), 64);
            crate::serial_println!(
                "[WAYLAND][DBUS] parse_error fd={} reason=invalid_header endian=0x{:x} proto={} pending={} head={}",
                client.fd,
                endian,
                protocol,
                client.recv_buf.len(),
                head.as_str()
            );
            return false;
        }
        let Some(body_len_u32) = read_u32_at(client.recv_buf.as_slice(), 4) else {
            return false;
        };
        let Some(req_serial) = read_u32_at(client.recv_buf.as_slice(), 8) else {
            return false;
        };
        let Some(fields_len_u32) = read_u32_at(client.recv_buf.as_slice(), 12) else {
            return false;
        };
        let body_len = body_len_u32 as usize;
        let fields_len = fields_len_u32 as usize;
        let fields_off = DBUS_HEADER_MIN;
        let fields_end = fields_off.saturating_add(fields_len);
        let body_off = align_up_usize(fields_end, 8);
        let total = body_off.saturating_add(body_len);
        if total > DBUS_MAX_MESSAGE_BYTES {
            crate::serial_println!(
                "[WAYLAND][DBUS] oversized msg fd={} total={} body={} fields={}",
                client.fd,
                total,
                body_len,
                fields_len
            );
            return false;
        }
        if client.recv_buf.len() < total {
            if client.msg_log_budget != 0 {
                client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
                wayland_log!(
                    "[WAYLAND][DBUS] msg wait_body fd={} pending={} need={} body={} fields={}",
                    client.fd,
                    client.recv_buf.len(),
                    total,
                    body_len,
                    fields_len
                );
            }
            return true;
        }
        let Some(header) = dbus_parse_header_fields(&client.recv_buf[fields_off..fields_end])
        else {
            let fields_head = dbus_hex_snippet(&client.recv_buf[fields_off..fields_end], 64);
            crate::serial_println!(
                "[WAYLAND][DBUS] parse_error fd={} reason=header_fields fields={} head={}",
                client.fd,
                fields_len,
                fields_head.as_str()
            );
            return false;
        };
        if client.msg_log_budget != 0 {
            client.msg_log_budget = client.msg_log_budget.saturating_sub(1);
            wayland_log!(
                "[WAYLAND][DBUS] msg fd={} type={} serial={} reply_serial={} body={} fields={} iface={} member={} dest={} sender={} path={} err={}",
                client.fd,
                msg_type,
                req_serial,
                header.reply_serial,
                body_len,
                fields_len,
                header.interface.as_str(),
                header.member.as_str(),
                header.destination.as_str(),
                header.sender.as_str(),
                header.path.as_str(),
                header.error_name.as_str()
            );
        }
        if client.action_trace_pending() {
            let matched = header.reply_serial == client.action_trace_serial;
            client.action_trace_msg_seen = true;
            wayland_log!(
                "[WAYLAND][DBUS] action-msg type={} msg_serial={} reply_serial={} sender={} dest={} err={} iface={} member={} match={} pending_serial={} fd={} pid={}",
                msg_type,
                req_serial,
                header.reply_serial,
                header.sender.as_str(),
                header.destination.as_str(),
                header.error_name.as_str(),
                header.interface.as_str(),
                header.member.as_str(),
                if matched { 1 } else { 0 },
                client.action_trace_serial,
                client.fd,
                client.action_trace_pid
            );
        }
        let want_fds = header.unix_fds as usize;
        let mut fds = Vec::new();
        if want_fds != 0 {
            if !client.unix_fd_negotiated {
                crate::serial_println!(
                    "[WAYLAND][DBUS] protocol error: message carries UNIX_FDS but unix-fd not negotiated (fd={})",
                    client.fd
                );
                return false;
            }
            if client.pending_fds.len() < want_fds {
                crate::serial_println!(
                    "[WAYLAND][DBUS] protocol error: missing fds fd={} want={} have={}",
                    client.fd,
                    want_fds,
                    client.pending_fds.len()
                );
                return false;
            }
            fds.extend_from_slice(&client.pending_fds[..want_fds]);
            client.pending_fds.drain(..want_fds);
        }

        #[cfg(feature = "mac-graphics-interaction12")]
        note_dbus_receive_message(client, total, msg_type, req_serial, &header);
        let body = client.recv_buf[body_off..body_off + body_len].to_vec();
        #[cfg(feature = "mac-graphics-workload")]
        if msg_type == DBUS_MSG_METHOD_CALL {
            mac_observe_dbus(
                client,
                1,
                req_serial,
                header.reply_serial,
                header.interface.as_str(),
                header.member.as_str(),
                header.signature.as_str(),
                &body,
                &client.recv_buf[..total],
                0,
                0,
                0,
                Some(client.recv_buf[2]),
            );
        }
        match msg_type {
            DBUS_MSG_METHOD_CALL | DBUS_MSG_METHOD_RETURN | DBUS_MSG_ERROR | DBUS_MSG_SIGNAL => {
                pending_messages.push(DbusIncomingMessage {
                    msg_type,
                    serial: req_serial,
                    header,
                    body,
                    fds,
                });
            }
            _ => {
                // Close any received fds for unsupported message types to avoid leaks.
                for fd_value in fds {
                    let _ = unix_socket::close(fd_value);
                }
            }
        }
        client.recv_buf.drain(..total);
    }
    true // Budget exhaustion retains the unparsed prefix and pending FDs.
}

fn dbus_parse_header_fields(raw: &[u8]) -> Option<DbusHeaderFields> {
    let mut out = DbusHeaderFields::default();
    let mut off = 0usize;
    while off < raw.len() {
        off = align_up_usize(off, 8);
        if off >= raw.len() {
            break;
        }
        let field_code = *raw.get(off)?;
        off = off.saturating_add(1);
        let (sig, next) = dbus_read_signature_value(raw, off)?;
        off = next;
        let sig_kind = sig.as_bytes().first().copied().unwrap_or(0);
        off = align_up_usize(off, dbus_type_align(sig_kind));
        match (field_code, sig_kind) {
            (DBUS_FIELD_PATH, b'o') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.path = v;
                off = next;
            }
            (DBUS_FIELD_INTERFACE, b's') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.interface = v;
                off = next;
            }
            (DBUS_FIELD_MEMBER, b's') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.member = v;
                off = next;
            }
            (DBUS_FIELD_ERROR_NAME, b's') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.error_name = v;
                off = next;
            }
            (DBUS_FIELD_REPLY_SERIAL, b'u') => {
                let v = read_u32_at(raw, off)?;
                out.reply_serial = v;
                off = off.saturating_add(4);
            }
            (DBUS_FIELD_DESTINATION, b's') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.destination = v;
                off = next;
            }
            (DBUS_FIELD_SENDER, b's') => {
                let (v, next) = dbus_read_string_value(raw, off)?;
                out.sender = v;
                off = next;
            }
            (DBUS_FIELD_SIGNATURE, b'g') => {
                let (v, next) = dbus_read_signature_value(raw, off)?;
                out.signature = v;
                off = next;
            }
            (DBUS_FIELD_UNIX_FDS, b'u') => {
                let v = read_u32_at(raw, off)?;
                out.unix_fds = v;
                off = off.saturating_add(4);
            }
            _ => {
                off = dbus_skip_variant_value(raw, off, sig_kind)?;
            }
        }
    }
    Some(out)
}

fn dbus_type_align(sig: u8) -> usize {
    match sig {
        b'u' | b's' | b'o' => 4,
        _ => 1,
    }
}

fn dbus_read_string_value(raw: &[u8], off: usize) -> Option<(String, usize)> {
    let len = read_u32_at(raw, off)? as usize;
    let start = off.saturating_add(4);
    let end = start.saturating_add(len);
    if end.saturating_add(1) > raw.len() {
        return None;
    }
    if raw[end] != 0 {
        return None;
    }
    let text = String::from(core::str::from_utf8(&raw[start..end]).ok()?);
    Some((text, end.saturating_add(1)))
}

fn dbus_read_signature_value(raw: &[u8], off: usize) -> Option<(String, usize)> {
    let len = *raw.get(off)? as usize;
    let start = off.saturating_add(1);
    let end = start.saturating_add(len);
    if end.saturating_add(1) > raw.len() {
        return None;
    }
    if raw[end] != 0 {
        return None;
    }
    let text = String::from(core::str::from_utf8(&raw[start..end]).ok()?);
    Some((text, end.saturating_add(1)))
}

fn dbus_skip_variant_value(raw: &[u8], off: usize, sig: u8) -> Option<usize> {
    match sig {
        b'u' => {
            let next = off.saturating_add(4);
            if next > raw.len() { None } else { Some(next) }
        }
        b's' | b'o' => dbus_read_string_value(raw, off).map(|(_, next)| next),
        b'g' => dbus_read_signature_value(raw, off).map(|(_, next)| next),
        _ => None,
    }
}
