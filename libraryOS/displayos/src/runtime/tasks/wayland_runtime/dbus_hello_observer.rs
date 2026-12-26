// Both the actual serializer/transport and native socket fixture use these
// bodies. The observer never chooses bytes, retries, budgets, or readiness.
fn queue_dbus_method_return_bytes(
    client: &mut DbusClient,
    request_serial: u32,
    wire_serial: u32,
    msg: &[u8],
) {
    #[cfg(feature = "mac-graphics-interaction12")]
    let receipt = if client.hello_probe_request != 0 && client.hello_probe_request == request_serial
    {
        client.hello_probe.as_mut().map(|probe| {
            (
                probe.token(),
                probe.prepare_queue(request_serial, wire_serial, client.sendq.len(), msg),
            )
        })
    } else {
        None
    };
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    let _ = (request_serial, wire_serial);
    client.sendq.extend_from_slice(msg);
    #[cfg(feature = "mac-graphics-interaction12")]
    if let Some((token, receipt)) = receipt {
        use crate::orchestrator::retirement::{PROBE, hello_clock};
        match receipt {
            Ok(Some(value)) => PROBE.hello_queued(value, hello_clock),
            Ok(None) => {}
            Err(error) => PROBE.hello_client_error(token, error),
        }
    }
}

// The actual error serializer and native transport fixture append through this
// same body. Decode the real serialized header before selecting the observer.
fn queue_dbus_error_reply_bytes(
    client: &mut DbusClient,
    request_serial: u32,
    wire_serial: u32,
    msg: &[u8],
) {
    #[cfg(feature = "mac-graphics-interaction12")]
    let selected = {
        use crate::orchestrator::retirement::PROBE;
        if request_serial == libos_common::control_retirement_probe::SELECTED_REQUEST_SERIAL
            && PROBE.recording()
        {
            let header = read_u32_at(msg, 12)
                .and_then(|n| 16usize.checked_add(n as usize))
                .and_then(|end| msg.get(16..end))
                .and_then(dbus_parse_header_fields);
            let actual_error = header
                .as_ref()
                .filter(|h| h.reply_serial == request_serial && h.signature == "s")
                .map_or("", |h| h.error_name.as_str());
            client.hello_probe.as_mut().map(|p| {
                p.selected_reply.prepare_queue(
                    request_serial,
                    wire_serial,
                    actual_error,
                    client.sendq.len(),
                    msg,
                )
            })
        } else {
            None
        }
    };
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    let _ = (request_serial, wire_serial);
    client.sendq.extend_from_slice(msg);
    #[cfg(feature = "mac-graphics-interaction12")]
    if let Some(result) = selected {
        use crate::orchestrator::retirement::{PROBE, hello_clock};
        match result {
            Ok(Some(receipt)) => PROBE.selected_reply_queued(receipt, hello_clock),
            Ok(None) => {}
            Err(error) => PROBE.selected_reply_signal(error),
        }
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_selected_positive_write(client: &mut DbusClient, wrote: usize, submitted: usize) {
    use crate::orchestrator::retirement::{PROBE, hello_clock};
    if !PROBE.recording() {
        return;
    }
    if let Some(probe) = client.hello_probe.as_mut() {
        match probe.selected_reply.positive_write(wrote, submitted) {
            Ok(Some(receipt)) => PROBE.selected_reply_written(receipt, hello_clock),
            Ok(None) => {}
            Err(error) => PROBE.selected_reply_signal(error),
        }
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_selected_send_signal(client: &mut DbusClient, would_block: bool) {
    use crate::orchestrator::retirement::PROBE;
    if !PROBE.recording() {
        return;
    }
    if let Some(probe) = client.hello_probe.as_mut() {
        let event = if would_block {
            probe.selected_reply.would_block()
        } else {
            probe.selected_reply.send_error()
        };
        if let Some(event) = event {
            PROBE.selected_reply_signal(event);
        }
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_hello_positive_write(client: &mut DbusClient, wrote: usize, submitted: usize) {
    use crate::orchestrator::retirement::{PROBE, hello_clock};
    if let Some(probe) = client.hello_probe.as_mut() {
        match probe.positive_write(wrote, submitted) {
            Ok(Some(receipt)) => PROBE.hello_written(receipt, hello_clock),
            Ok(None) => {}
            Err(error) => PROBE.hello_client_error(probe.token(), error),
        }
    }
}

// Same positive-receive/complete-message product body in native transport tests.
#[cfg(feature = "mac-graphics-interaction12")]
fn process_dbus_auth_with_receive(
    client: &mut DbusClient,
    mut accepted: impl FnMut(u32) -> Option<libos_common::control_retirement_probe::HelloToken>,
) -> bool {
    let prior = client.hello_probe.as_ref().map(|v| v.token());
    let before = client
        .receive_counter
        .total()
        .checked_sub(client.recv_buf.len() as u64);
    let mut selected = None;
    let result = process_dbus_auth_with_observer(client, |pid| {
        let token = accepted(pid);
        if selected.is_none() {
            selected = token;
        }
    });
    if let Some(token) = selected {
        client.hello_probe = Some(libos_common::control_retirement_probe::HelloClient::new(
            token,
        ));
        note_dbus_receive_bound(client, token);
    } else if let Some(token) = prior {
        use crate::orchestrator::retirement::PROBE;
        if client.receive_counter.enabled() && PROBE.recording() {
            match (
                before,
                client
                    .receive_counter
                    .total()
                    .checked_sub(client.recv_buf.len() as u64),
            ) {
                (Some(start), Some(end)) if start == end => {}
                (Some(start), Some(end)) if start < end => {
                    PROBE.receive_nonrequest(token, start, end)
                }
                _ => PROBE.incomplete(),
            }
        }
    }
    result
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_receive_bound(
    client: &DbusClient,
    token: libos_common::control_retirement_probe::HelloToken,
) {
    use crate::orchestrator::retirement::PROBE;
    if !client.receive_counter.enabled() {
        PROBE.incomplete();
        return;
    }
    if let Some(parsed) = client
        .receive_counter
        .total()
        .checked_sub(client.recv_buf.len() as u64)
    {
        PROBE.receive_bound(token, client.receive_counter.total(), parsed);
    } else {
        PROBE.incomplete();
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_receive_positive(client: &mut DbusClient, read: usize, submitted: usize) {
    use crate::orchestrator::retirement::{PROBE, hello_clock};
    if !client.receive_counter.enabled() || !PROBE.recording() {
        return;
    }
    match client.receive_counter.advance(read, submitted) {
        Ok(Some((start, end))) => {
            if let Some(hello) = client.hello_probe.as_ref() {
                PROBE.receive_read(hello.token(), start, end, hello_clock);
            }
        }
        Ok(None) => {}
        Err(()) => PROBE.incomplete(),
    }
}

#[cfg(feature = "mac-graphics-interaction12")]
fn note_dbus_receive_message(
    client: &mut DbusClient,
    total: usize,
    kind: u8,
    serial: u32,
    header: &DbusHeaderFields,
) {
    use crate::orchestrator::retirement::PROBE;
    if !client.receive_counter.enabled() || !PROBE.recording() {
        return;
    }
    let Some(hello) = client.hello_probe.as_ref() else {
        return;
    };
    let Some((start, end)) = client
        .receive_counter
        .message_range(client.recv_buf.len(), total)
    else {
        PROBE.incomplete();
        return;
    };
    let request = (kind == DBUS_MSG_METHOD_CALL).then(|| {
        (
            serial,
            libos_common::mac_graphics_dbus_probe::method_code(&header.interface, &header.member),
            client.recv_buf[2],
        )
    });
    PROBE.receive_parsed(
        hello.token(),
        start,
        end,
        request,
        &client.recv_buf[..total],
    );
    if kind == DBUS_MSG_METHOD_CALL {
        if let Some(probe) = client.hello_probe.as_mut() {
            probe.selected_reply.request(
                serial,
                libos_common::mac_graphics_dbus_probe::method_code(
                    &header.interface,
                    &header.member,
                ),
                &client.recv_buf[..total],
            );
        }
    }
}
