const WL_SURFACE_EVT_ENTER: u16 = 0;
const WL_SEAT_CAP_KEYBOARD: u32 = 0x2;
const WL_KEYBOARD_EVT_MODIFIERS: u16 = 4;
const WL_KEYBOARD_RELEASE: u16 = 0;

fn request_log_pid(client: &WaylandClient) -> u32 {
    if client.peer_pid != 0 {
        client.peer_pid
    } else {
        client.pid_hint
    }
}

fn is_xdg_registry_interface(interface: &str) -> bool {
    interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6
}

fn xdg_trace_kind(role: ObjectRole, opcode: u16) -> Option<&'static str> {
    match (role, opcode) {
        (ObjectRole::Registry, WL_REGISTRY_BIND) => Some("registry_bind"),
        (ObjectRole::XdgWmBase, XDG_WM_BASE_GET_XDG_SURFACE) => Some("get_xdg_surface"),
        (ObjectRole::XdgSurface, XDG_SURFACE_GET_TOPLEVEL) => Some("get_toplevel"),
        (ObjectRole::XdgSurface, XDG_SURFACE_ACK_CONFIGURE) => Some("ack_configure"),
        _ => None,
    }
}

fn parse_and_dispatch(client: &mut WaylandClient, now_ms: u64) -> bool {
    let mut consumed = 0usize;
    let total = client.recv_buf.len();
    while total.saturating_sub(consumed) >= 8 {
        let Some(obj_id) = read_u32_at(client.recv_buf.as_slice(), consumed) else {
            crate::serial_println!(
                "[WAYLAND][PARSE] tag={} invalid header obj at off={} total={}",
                client.tag,
                consumed,
                total
            );
            return false;
        };
        let Some(szop) = read_u32_at(client.recv_buf.as_slice(), consumed.saturating_add(4)) else {
            crate::serial_println!(
                "[WAYLAND][PARSE] tag={} invalid header szop at off={} total={}",
                client.tag,
                consumed,
                total
            );
            return false;
        };
        let msg_size = (szop >> 16) as usize;
        let opcode = (szop & 0xFFFF) as u16;
        let pre_bind = client.client_pre_bind_trace_active();
        let post_xdg_bind = client.client_post_xdg_bind_trace_active();
        if client.note_parse_complete_header(pre_bind, post_xdg_bind) {
            crate::serial_println!(
                "[WAYLAND][PARSE] kind=complete_header tag={} pid={} obj={} op={} msg_size={} off={} total={} recv_buf={} pre_bind={} post_xdg_bind={} count={} pre_bind_count={} post_xdg_bind_count={}",
                client.tag,
                request_log_pid(client),
                obj_id,
                opcode,
                msg_size,
                consumed,
                total,
                client.recv_buf.len(),
                if pre_bind { 1 } else { 0 },
                if post_xdg_bind { 1 } else { 0 },
                client.parse_complete_header_count,
                client.parse_pre_bind_complete_header_count,
                client.parse_post_xdg_bind_complete_header_count
            );
        }
        if msg_size < 8 {
            crate::serial_println!(
                "[WAYLAND][PARSE] tag={} invalid msg_size={} obj={} op={}",
                client.tag,
                msg_size,
                obj_id,
                opcode
            );
            return false;
        }
        if total.saturating_sub(consumed) < msg_size {
            if client.note_parse_incomplete_frame(pre_bind) {
                crate::serial_println!(
                    "[WAYLAND][PARSE] kind=incomplete_frame tag={} pid={} obj={} op={} msg_size={} available={} recv_buf={} pre_bind={} count={} pre_bind_count={}",
                    client.tag,
                    request_log_pid(client),
                    obj_id,
                    opcode,
                    msg_size,
                    total.saturating_sub(consumed),
                    client.recv_buf.len(),
                    if pre_bind { 1 } else { 0 },
                    client.parse_incomplete_frame_count,
                    client.parse_pre_bind_incomplete_frame_count
                );
            }
            break;
        }
        let start = consumed.saturating_add(8);
        let end = consumed.saturating_add(msg_size);
        let body = client.recv_buf[start..end].to_vec();
        let role = client
            .objects
            .get(&obj_id)
            .copied()
            .unwrap_or(ObjectRole::Unknown);
        let pre_bind = client.client_pre_bind_trace_active();
        let post_xdg_bind = client.client_post_xdg_bind_trace_active();
        if client.note_parse_request_decoded(pre_bind, post_xdg_bind) {
            crate::serial_println!(
                "[WAYLAND][PARSE] kind=request_decoded tag={} pid={} obj={} role={} op={} body_len={} msg_size={} recv_buf={} pre_bind={} post_xdg_bind={} count={} pre_bind_count={} post_xdg_bind_count={}",
                client.tag,
                request_log_pid(client),
                obj_id,
                object_role_label(role),
                opcode,
                body.len(),
                msg_size,
                client.recv_buf.len(),
                if pre_bind { 1 } else { 0 },
                if post_xdg_bind { 1 } else { 0 },
                client.parse_request_decoded_count,
                client.parse_pre_bind_request_decoded_count,
                client.parse_post_xdg_bind_request_decoded_count
            );
        }
        if post_xdg_bind {
            client.note_post_xdg_bind_request_decoded(obj_id, role, opcode, body.len());
        }
        if matches!(role, ObjectRole::Registry) && opcode == WL_REGISTRY_BIND {
            if client.note_parse_registry_bind_raw(pre_bind) {
                crate::serial_println!(
                    "[WAYLAND][PARSE] kind=registry_bind_raw tag={} pid={} obj={} role={} op={} body_len={} recv_buf={} pre_bind={} count={} pre_bind_count={}",
                    client.tag,
                    request_log_pid(client),
                    obj_id,
                    object_role_label(role),
                    opcode,
                    body.len(),
                    client.recv_buf.len(),
                    if pre_bind { 1 } else { 0 },
                    client.parse_registry_bind_raw_count,
                    client.parse_pre_bind_registry_bind_raw_count
                );
            }
        } else if matches!(role, ObjectRole::Unknown)
            && client.note_parse_unknown_object_opcode(pre_bind, post_xdg_bind)
        {
            crate::serial_println!(
                "[WAYLAND][PARSE] kind=unknown_object_opcode tag={} pid={} obj={} role={} op={} body_len={} recv_buf={} pre_bind={} post_xdg_bind={} count={} pre_bind_count={} post_xdg_bind_count={}",
                client.tag,
                request_log_pid(client),
                obj_id,
                object_role_label(role),
                opcode,
                body.len(),
                client.recv_buf.len(),
                if pre_bind { 1 } else { 0 },
                if post_xdg_bind { 1 } else { 0 },
                client.parse_unknown_object_opcode_count,
                client.parse_pre_bind_unknown_object_opcode_count,
                client.parse_post_xdg_bind_unknown_object_opcode_count
            );
        }
        if client.req_log_budget > 0 {
            client.req_log_budget = client.req_log_budget.saturating_sub(1);
            match (role, opcode) {
                (ObjectRole::Registry, WL_REGISTRY_BIND) => {
                    let mut cur = ParseCursor::new(body.as_slice());
                    let bind_name = cur.read_u32().unwrap_or(0);
                    let bind_iface = cur.read_string().unwrap_or_default();
                    let bind_version = cur.read_u32().unwrap_or(0);
                    let bind_new_id = cur.read_u32().unwrap_or(0);
                    crate::serial_println!(
                        "[WAYLAND][REQ] tag={} pid={} obj={} role={} op={} body_len={} bind_name={} iface={} ver={} new_id={}",
                        client.tag,
                        request_log_pid(client),
                        obj_id,
                        object_role_label(role),
                        opcode,
                        body.len(),
                        bind_name,
                        bind_iface.as_str(),
                        bind_version,
                        bind_new_id
                    );
                }
                (ObjectRole::XdgWmBase, XDG_WM_BASE_GET_XDG_SURFACE) => {
                    let mut cur = ParseCursor::new(body.as_slice());
                    let xdg_surface_id = cur.read_u32().unwrap_or(0);
                    let wl_surface_id = cur.read_u32().unwrap_or(0);
                    crate::serial_println!(
                        "[WAYLAND][REQ] tag={} pid={} obj={} role={} op={} body_len={} xdg_surface_id={} wl_surface_id={}",
                        client.tag,
                        request_log_pid(client),
                        obj_id,
                        object_role_label(role),
                        opcode,
                        body.len(),
                        xdg_surface_id,
                        wl_surface_id
                    );
                }
                (ObjectRole::XdgSurface, XDG_SURFACE_GET_TOPLEVEL) => {
                    let mut cur = ParseCursor::new(body.as_slice());
                    let toplevel_id = cur.read_u32().unwrap_or(0);
                    crate::serial_println!(
                        "[WAYLAND][REQ] tag={} pid={} obj={} role={} op={} body_len={} toplevel_id={}",
                        client.tag,
                        request_log_pid(client),
                        obj_id,
                        object_role_label(role),
                        opcode,
                        body.len(),
                        toplevel_id
                    );
                }
                _ => {
                    crate::serial_println!(
                        "[WAYLAND][REQ] tag={} pid={} obj={} role={} op={} body_len={}",
                        client.tag,
                        request_log_pid(client),
                        obj_id,
                        object_role_label(role),
                        opcode,
                        body.len()
                    );
                }
            }
        }
        if !handle_request(client, now_ms, obj_id, opcode, body.as_slice()) {
            if let Some(kind) = xdg_trace_kind(role, opcode) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind={} outcome=dispatch_reject obj={} role={} op={} body_len={}",
                    client.tag,
                    request_log_pid(client),
                    kind,
                    obj_id,
                    object_role_label(role),
                    opcode,
                    body.len()
                );
            }
            crate::serial_println!(
                "[WAYLAND][REQ] reject tag={} pid={} obj={} role={} op={} body_len={}",
                client.tag,
                request_log_pid(client),
                obj_id,
                object_role_label(role),
                opcode,
                body.len()
            );
            return false;
        }
        consumed = consumed.saturating_add(msg_size);
    }
    if consumed > 0 {
        client.recv_buf.drain(..consumed);
    }
    true
}

fn object_role_label(role: ObjectRole) -> &'static str {
    match role {
        ObjectRole::Display => "display",
        ObjectRole::Registry => "registry",
        ObjectRole::Compositor => "compositor",
        ObjectRole::Shm => "shm",
        ObjectRole::ShmPool => "shm_pool",
        ObjectRole::Buffer => "buffer",
        ObjectRole::Surface => "surface",
        ObjectRole::Seat => "seat",
        ObjectRole::Output => "output",
        ObjectRole::Subcompositor => "subcompositor",
        ObjectRole::Subsurface => "subsurface",
        ObjectRole::DataDeviceManager => "data_device_manager",
        ObjectRole::DataSource => "data_source",
        ObjectRole::DataDevice => "data_device",
        ObjectRole::DataOffer => "data_offer",
        ObjectRole::Pointer => "pointer",
        ObjectRole::Keyboard => "keyboard",
        ObjectRole::Callback => "callback",
        ObjectRole::XdgWmBase => "xdg_wm_base",
        ObjectRole::XdgSurface => "xdg_surface",
        ObjectRole::XdgToplevel => "xdg_toplevel",
        ObjectRole::Region => "region",
        ObjectRole::Positioner => "positioner",
        ObjectRole::Popup => "popup",
        ObjectRole::Viewporter => "viewporter",
        ObjectRole::Viewport => "viewport",
        ObjectRole::FractionalScaleManager => "fractional_scale_manager",
        ObjectRole::FractionalScale => "fractional_scale",
        ObjectRole::XdgOutputManager => "xdg_output_manager",
        ObjectRole::XdgOutput => "xdg_output",
        ObjectRole::TextInputManager => "text_input_manager",
        ObjectRole::TextInput => "text_input",
        ObjectRole::Unknown => "unknown",
    }
}

fn handle_request(
    client: &mut WaylandClient,
    now_ms: u64,
    obj_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    let role = client
        .objects
        .get(&obj_id)
        .copied()
        .unwrap_or(ObjectRole::Unknown);
    match role {
        ObjectRole::Display => handle_display_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::Registry => handle_registry_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::Compositor => handle_compositor_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::Shm => handle_shm_request(client, opcode, body),
        ObjectRole::ShmPool => handle_shm_pool_request(client, obj_id, opcode, body),
        ObjectRole::Buffer => handle_buffer_request(client, obj_id, opcode),
        ObjectRole::Surface => handle_surface_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::Seat => handle_seat_request(client, obj_id, opcode, body),
        ObjectRole::Output => handle_output_request(client, obj_id, opcode, body),
        ObjectRole::Subcompositor => handle_subcompositor_request(client, obj_id, opcode, body),
        ObjectRole::Subsurface => handle_subsurface_request(client, obj_id, opcode, body),
        ObjectRole::DataDeviceManager => {
            handle_data_device_manager_request(client, obj_id, opcode, body)
        }
        ObjectRole::DataSource => handle_data_source_request(client, obj_id, opcode, body),
        ObjectRole::DataDevice => handle_data_device_request(client, obj_id, opcode, body),
        ObjectRole::DataOffer => handle_data_offer_request(client, obj_id, opcode, body),
        ObjectRole::Pointer => shared_pointer_request(client,obj_id,opcode,body),
        // The captured workload's seat has no release, as before.
        ObjectRole::Keyboard if cfg!(feature = "mac-graphics-workload") => true,
        ObjectRole::Keyboard => {
            if opcode == WL_KEYBOARD_RELEASE {
                remove_object(client, obj_id);
                queue_delete_id(client, 1, obj_id);
            }
            true
        }
        ObjectRole::XdgWmBase => handle_xdg_wm_base_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::XdgSurface => handle_xdg_surface_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::XdgToplevel => handle_xdg_toplevel_request(client, obj_id, opcode, body),
        // The captured workload opens no popup and answers these as before.
        ObjectRole::Region | ObjectRole::Positioner | ObjectRole::Popup
            if cfg!(feature = "mac-graphics-workload") => true,
        ObjectRole::Region => handle_region_request(client, obj_id, opcode, body),
        ObjectRole::Positioner => handle_positioner_request(client, obj_id, opcode, body),
        ObjectRole::Popup => handle_popup_request(client, now_ms, obj_id, opcode, body),
        ObjectRole::Viewporter => handle_viewporter_request(client, obj_id, opcode, body),
        ObjectRole::Viewport => handle_viewport_request(client, obj_id, opcode, body),
        ObjectRole::FractionalScaleManager => {
            handle_fractional_scale_manager_request(client, obj_id, opcode, body)
        }
        ObjectRole::FractionalScale => handle_fractional_scale_request(client, obj_id, opcode),
        ObjectRole::XdgOutputManager => {
            handle_xdg_output_manager_request(client, obj_id, opcode, body)
        }
        ObjectRole::XdgOutput => handle_xdg_output_request(client, obj_id, opcode),
        ObjectRole::TextInputManager => {
            handle_text_input_manager_request(client, obj_id, opcode, body)
        }
        ObjectRole::TextInput => handle_text_input_request(client, obj_id, opcode, body),
        ObjectRole::Callback | ObjectRole::Unknown => true,
    }
}

fn handle_display_request(
    client: &mut WaylandClient,
    now_ms: u64,
    _object_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_DISPLAY_SYNC => {
            if body.len() < 4 {
                return false;
            }
            let callback_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            if client
                .objects
                .values()
                .any(|role| matches!(role, ObjectRole::Registry))
            {
                client.record_registry_roundtrip_ms(now_ms);
            }
            client.objects.insert(callback_id, ObjectRole::Callback);
            let mut payload = Vec::new();
            push_u32(&mut payload, wayland_callback_data(now_ms));
            queue_event(
                client,
                callback_id,
                WL_CALLBACK_EVT_DONE,
                payload.as_slice(),
            );
            queue_delete_id(client, 1, callback_id);
            let (pending, should_log) =
                client.note_display_sync_callback_queued(callback_id, client.sendq.len());
            if should_log {
                crate::serial_println!(
                    "[WAYLAND][SYNC_CALLBACK] tag={} pid={} phase=queued callback={} q_after={} pending_bytes={} queued_count={} first_registry_roundtrip_ms={}",
                    client.tag,
                    request_log_pid(client),
                    callback_id,
                    client.sendq.len(),
                    pending,
                    client.display_sync_callback_queued_count,
                    client.first_registry_roundtrip_ms
                );
            }
            remove_object(client, callback_id);
            true
        }
        WL_DISPLAY_GET_REGISTRY => {
            if body.len() < 4 {
                return false;
            }
            let registry_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            client.objects.insert(registry_id, ObjectRole::Registry);
            wayland_ladder_log_registry_seen(client, registry_id);
            queue_registry_globals(client, registry_id, now_ms);
            true
        }
        _ => true,
    }
}

fn handle_registry_request(
    client: &mut WaylandClient,
    now_ms: u64,
    object_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    if opcode != WL_REGISTRY_BIND {
        return true;
    }
    let mut cur = ParseCursor::new(body);
    let Some(name) = cur.read_u32() else {
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=registry_bind outcome=malformed field=name body_len={}",
            client.tag,
            request_log_pid(client),
            body.len()
        );
        return false;
    };
    let Some(interface) = cur.read_string() else {
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=registry_bind outcome=malformed field=interface name={} body_len={}",
            client.tag,
            request_log_pid(client),
            name,
            body.len()
        );
        return false;
    };
    let Some(version) = cur.read_u32() else {
        if is_xdg_registry_interface(interface.as_str()) {
            client.note_xdg_registry_bind_malformed();
        }
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=registry_bind outcome=malformed field=version name={} iface={} body_len={}",
            client.tag,
            request_log_pid(client),
            name,
            interface.as_str(),
            body.len()
        );
        return false;
    };
    let Some(new_id) = cur.read_u32() else {
        if is_xdg_registry_interface(interface.as_str()) {
            client.note_xdg_registry_bind_malformed();
        }
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=registry_bind outcome=malformed field=new_id name={} iface={} ver={} body_len={}",
            client.tag,
            request_log_pid(client),
            name,
            interface.as_str(),
            version,
            body.len()
        );
        return false;
    };
    if is_xdg_registry_interface(interface.as_str()) {
        client.note_xdg_registry_bind_attempt(new_id, name);
        emit_presentable_surface_wayland_client_edge(
            client,
            abi::klog2::KlogEventId::XdgRegistryBindIntentObserved,
            new_id,
            name as u64,
        );
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=registry_bind_attempt name={} iface={} ver={} new_id={} attempts={}",
            client.tag,
            request_log_pid(client),
            name,
            interface.as_str(),
            version,
            new_id,
            client.xdg_registry_bind_attempt_count
        );
    }
    let mut reject_reason = None;
    let (advertised_present, advertised_name, advertised_iface, advertised_ver, global_flushed) =
        match client.registry_globals.get(&name) {
            Some(global) => (
                true,
                global.name,
                String::from(global.interface.as_str()),
                global.version,
                global.flushed,
            ),
            None => (false, 0, String::new(), 0, false),
        };
    client.note_registry_bind_decoded(interface.as_str());
    let advertised_match = advertised_present
        && advertised_name == name
        && advertised_iface.as_str() == interface.as_str();
    let flushed_match = advertised_match && global_flushed;
    let role = if advertised_present {
        role_for_bind(advertised_name, advertised_iface.as_str())
    } else {
        ObjectRole::Unknown
    };
    let server_misclassified = advertised_present
        && is_xdg_registry_interface(interface.as_str())
        && advertised_match
        && role != ObjectRole::XdgWmBase;
    crate::serial_println!(
        "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=registry_bind outcome=decoded proof_source=structured proof_status=decoded registry_id={} requested_name={} advertised_present={} advertised_name={} requested_iface={} advertised_iface={} advertised_ver={} requested_ver={} new_id={} global_flushed={} advertised_match={} flushed_match={} role={} server_misclassified={} registry_bind_decoded={} xdg_registry_bind_decoded={}",
        client.tag,
        request_log_pid(client),
        client.tag,
        object_id,
        name,
        if advertised_present { 1 } else { 0 },
        advertised_name,
        interface.as_str(),
        advertised_iface.as_str(),
        advertised_ver,
        version,
        new_id,
        if global_flushed { 1 } else { 0 },
        if advertised_match { 1 } else { 0 },
        if flushed_match { 1 } else { 0 },
        object_role_label(role),
        if server_misclassified { 1 } else { 0 },
        client.registry_bind_decoded_count,
        client.xdg_registry_bind_decoded_count
    );
    if client.objects.get(&object_id) != Some(&ObjectRole::Registry) {
        reject_reason = Some("registry_object_missing");
    } else if !advertised_present {
        reject_reason = Some("global_not_advertised");
    } else if !global_flushed {
        reject_reason = Some("global_not_flushed");
    } else if advertised_name != name || advertised_iface.as_str() != interface.as_str() {
        reject_reason = Some("advertised_interface_mismatch");
    } else if version > advertised_ver {
        reject_reason = Some("version_exceeds_advertised");
    } else if new_id == 0 {
        reject_reason = Some("zero_new_id");
    } else if client.objects.contains_key(&new_id) {
        reject_reason = Some("duplicate_new_id");
    }
    if role == ObjectRole::Unknown && reject_reason.is_none() {
        reject_reason = Some("unknown_role");
    }
    if let Some(reason) = reject_reason {
        client.record_registry_bind_rejected(interface.as_str());
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=registry_bind outcome=rejected proof_source=structured proof_status=rejected reject_reason={} registry_id={} requested_name={} advertised_name={} requested_iface={} advertised_iface={} advertised_ver={} requested_ver={} new_id={} global_flushed={} advertised_match={} flushed_match={} role={} server_misclassified={} registry_bind_rejected={} xdg_registry_bind_rejected={}",
            client.tag,
            request_log_pid(client),
            client.tag,
            reason,
            object_id,
            name,
            advertised_name,
            interface.as_str(),
            advertised_iface.as_str(),
            advertised_ver,
            version,
            new_id,
            if global_flushed { 1 } else { 0 },
            if advertised_match { 1 } else { 0 },
            if flushed_match { 1 } else { 0 },
            object_role_label(role),
            if server_misclassified { 1 } else { 0 },
            client.registry_bind_rejected_count,
            client.xdg_registry_bind_rejected_count
        );
        return false;
    }
    client.record_registry_bind_accepted(now_ms, role, advertised_iface.as_str(), new_id);
    crate::serial_println!(
        "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=registry_bind outcome=accepted proof_source=structured proof_status=accepted registry_id={} requested_name={} advertised_name={} requested_iface={} advertised_iface={} advertised_ver={} requested_ver={} new_id={} global_flushed={} advertised_match={} flushed_match={} role={} server_misclassified={} registry_bind_accepted={} xdg_registry_bind_accepted={}",
        client.tag,
        request_log_pid(client),
        client.tag,
        object_id,
        name,
        advertised_name,
        interface.as_str(),
        advertised_iface.as_str(),
        advertised_ver,
        version,
        new_id,
        if global_flushed { 1 } else { 0 },
        if advertised_match { 1 } else { 0 },
        if flushed_match { 1 } else { 0 },
        object_role_label(role),
        if server_misclassified { 1 } else { 0 },
        client.registry_bind_accepted_count,
        client.xdg_registry_bind_accepted_count
    );
    client.objects.insert(new_id, role);
    match role {
        ObjectRole::Shm => {
            queue_shm_formats(client, new_id);
        }
        ObjectRole::Seat => {
            queue_seat_state(client, new_id);
            client.resource_versions.insert(new_id, version);
            if version >= 2 {
                let mut name = Vec::new();
                push_string(&mut name, "seat0");
                queue_event(client, new_id, WL_SEAT_EVT_NAME, &name);
            }
        }
        ObjectRole::Output => {
            client.resource_versions.insert(new_id, version);
            queue_output_state(client, new_id, version);
            queue_surface_enter_for_all(client, new_id);
        }
        ObjectRole::XdgOutputManager => {
            client.resource_versions.insert(new_id, version);
        }
        ObjectRole::XdgWmBase => {
            client.resource_versions.insert(new_id, version);
            let serial = client.next_serial();
            if queue_xdg_wm_base_ping(client, new_id, serial) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=xdg_wm_base_ping outcome=queued reason=registry_bind wm_base_id={} serial={} window_ready_proof=0",
                    client.tag,
                    request_log_pid(client),
                    client.tag,
                    new_id,
                    serial
                );
            }
        }
        _ => {}
    }
    wayland_ladder_log_global_bound(client, role, name, interface.as_str(), version, new_id);
    true
}

fn handle_compositor_request(
    client: &mut WaylandClient,
    now_ms: u64,
    object_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_COMPOSITOR_CREATE_SURFACE => {
            let Some(id) = read_u32_at(body, 0) else {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} client_tag={} pid={} kind=create_surface outcome=rejected proof_source=structured proof_status=rejected reject_reason=malformed_body wl_compositor_id={} compositor_id={} wl_surface_id=0 surface_id=0 surface_concrete=0 object_reuse=0 body_len={}",
                    client.tag,
                    client.tag,
                    request_log_pid(client),
                    object_id,
                    object_id,
                    body.len()
                );
                return false;
            };
            if id == 0 {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} client_tag={} pid={} kind=create_surface outcome=rejected proof_source=structured proof_status=rejected reject_reason=zero_new_id wl_compositor_id={} compositor_id={} wl_surface_id={} surface_id={} surface_concrete=0 object_reuse=1",
                    client.tag,
                    client.tag,
                    request_log_pid(client),
                    object_id,
                    object_id,
                    id,
                    id
                );
                return false;
            }
            if client.objects.contains_key(&id) || client.surfaces.contains_key(&id) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} client_tag={} pid={} kind=create_surface outcome=rejected proof_source=structured proof_status=rejected reject_reason=duplicate_new_id wl_compositor_id={} compositor_id={} wl_surface_id={} surface_id={} surface_concrete=0 object_reuse=1",
                    client.tag,
                    client.tag,
                    request_log_pid(client),
                    object_id,
                    object_id,
                    id,
                    id
                );
                return false;
            }
            let _ = client
                .record_presentable_surface_wl_compositor_bound_from_authority_object(object_id);
            client.objects.insert(id, ObjectRole::Surface);
            client.surfaces.insert(id, SurfaceState::default());
            crate::serial_println_atomic!(
                "[WAYLAND][XDGTRACE] tag={} client_tag={} pid={} kind=create_surface outcome=accepted proof_source=structured proof_status=accepted wl_compositor_id={} compositor_id={} wl_surface_id={} surface_id={} surface_concrete=1",
                client.tag,
                client.tag,
                request_log_pid(client),
                object_id,
                object_id,
                id,
                id
            );
            wayland_log!(
                "[WAYLAND] req create_surface tag={} pid={} surface_id={}",
                client.tag,
                client.pid_hint,
                id
            );
            queue_surface_enter_for_bound_outputs(client, id);
            dispatch_phase_hook_first_create_surface(client, now_ms, id);
            true
        }
        WL_COMPOSITOR_CREATE_REGION => {
            if body.len() < 4 {
                return false;
            }
            let id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            client.objects.insert(id, ObjectRole::Region);
            client.regions.insert(id, None);
            true
        }
        _ => true,
    }
}

fn handle_shm_request(client: &mut WaylandClient, opcode: u16, body: &[u8]) -> bool {
    if opcode != WL_SHM_CREATE_POOL {
        return true;
    }
    let mut cur = ParseCursor::new(body);
    let Some(pool_id) = cur.read_u32() else {
        return false;
    };
    let Some(size) = cur.read_i32() else {
        return false;
    };
    if pool_id==0 || size<=0 || client.objects.contains_key(&pool_id)
        || client.shm_pools.contains_key(&pool_id) { return false; }
    let channel_pool = client
        .channel
        .as_ref()
        .and_then(|channel| channel.lock().take_pool(size as usize));
    let fd = if client.channel.is_some() {
        -1
    } else {
        client.pending_fds.pop_front().unwrap_or(-1)
    };
    client.objects.insert(pool_id, ObjectRole::ShmPool);
    let mut pool = ShmPoolState {
        fd,
        size,
        map_addr: 0,
        map_len: 0,
        buffer_count: 0,
        destroyed: false,
    };
    if let Some((addr, len)) = channel_pool {
        // The channel's pool page is mapped in DisplayOS already; it is
        // never unmapped through the pool (`fd` stays -1).
        pool.map_addr = addr;
        pool.map_len = len;
    } else {
        ensure_shm_pool_mapped(&mut pool);
    }
    client.shm_pools.insert(pool_id, pool);
    true
}

include!("shared_cursor.rs");

fn handle_seat_request(
    client: &mut WaylandClient,
    seat_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_SEAT_GET_POINTER => {
            if body.len() < 4 {
                return false;
            }
            let id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            #[cfg(feature = "mac-graphics-workload")]
            if !mac_seat_pointer(client, id) {
                return false;
            }
            if id != 0 {
                client.objects.insert(id, ObjectRole::Pointer);
                client.inherit_resource_version(seat_id, id);
                if cfg!(feature="dawn-virgl") || !cfg!(feature = "mac-graphics-workload") {
                    client.pointer_focus.insert(id,None);
                }
            }
            true
        }
        WL_SEAT_GET_KEYBOARD => {
            if body.len() < 4 {
                return false;
            }
            let id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
            if id == 0 {
                return false;
            }
            #[cfg(feature = "mac-graphics-workload")]
            if !mac_seat_keyboard(client, id) {
                return false;
            }
            client.objects.insert(id, ObjectRole::Keyboard);
            client.inherit_resource_version(seat_id, id);
            #[cfg(not(feature = "mac-graphics-workload"))]
            {
                let Some(()) = client.keymaps.queue(client.sendq.len()) else {
                    return false;
                };
                let mut payload = Vec::with_capacity(8);
                push_u32(&mut payload, 1); // WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1
                push_u32(&mut payload, libos_common::mac_graphics_keymap::US_KEYMAP.len() as u32);
                queue_event(client, id, 0, &payload);
                queue_keyboard_modifiers(client, id);
                queue_keyboard_repeat(client, id);
            }
            true
        }
        WL_SEAT_GET_TOUCH => {
            // touch is not supported yet.
            true
        }
        _ => true,
    }
}

fn handle_output_request(
    client: &mut WaylandClient,
    output_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    // wl_output.release is the only request and was added in version 3.
    let version = client.resource_versions.get(&output_id).copied().unwrap_or(0);
    if version < 3 || opcode != 0 || !body.is_empty() {
        return false;
    }
    remove_object(client, output_id);
    queue_delete_id(client, 1, output_id);
    true
}

fn queue_surface_enter(client: &mut WaylandClient, surface_id: u32, output_id: u32) {
    if surface_id == 0 || output_id == 0 || !client.surfaces.contains_key(&surface_id) {
        return;
    }
    let mut payload = Vec::new();
    push_u32(&mut payload, output_id);
    queue_event(client, surface_id, WL_SURFACE_EVT_ENTER, payload.as_slice());
}

fn queue_surface_enter_for_bound_outputs(client: &mut WaylandClient, surface_id: u32) {
    let outputs: Vec<_> = client.objects.iter()
        .filter_map(|(&id, role)| (*role == ObjectRole::Output).then_some(id))
        .collect();
    for output_id in outputs {
        queue_surface_enter(client, surface_id, output_id);
    }
}

#[cfg(not(feature = "mac-graphics-workload"))]
fn queue_keyboard_modifiers(client: &mut WaylandClient, keyboard_id: u32) {
    if keyboard_id == 0 {
        return;
    }
    let mut payload = Vec::new();
    push_u32(&mut payload, client.next_serial());
    push_u32(&mut payload, 0);
    push_u32(&mut payload, 0);
    push_u32(&mut payload, 0);
    push_u32(&mut payload, desktop_keyboard_group());
    queue_event(
        client,
        keyboard_id,
        WL_KEYBOARD_EVT_MODIFIERS,
        payload.as_slice(),
    );
}

fn queue_surface_enter_for_all(client: &mut WaylandClient, output_id: u32) {
    let surface_ids = client.surfaces.keys().copied().collect::<Vec<_>>();
    for surface_id in surface_ids {
        queue_surface_enter(client, surface_id, output_id);
    }
}

fn handle_subcompositor_request(
    client: &mut WaylandClient,
    subcompositor_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_SUBCOMPOSITOR_DESTROY => {
            remove_object(client, subcompositor_id);
            true
        }
        WL_SUBCOMPOSITOR_GET_SUBSURFACE => {
            let mut cur = ParseCursor::new(body);
            let (Some(id), Some(surface), Some(parent)) = (cur.read_u32(), cur.read_u32(), cur.read_u32()) else { return false };
            if body.len() != 12 || id == 0 || client.objects.contains_key(&id)
                || !client.surfaces.contains_key(&parent)
                || !client.surfaces.get(&surface).is_some_and(|s| s.xdg_surface_id == 0)
                || client.cursor_roles.contains(&surface)
                || !client.subsurface_roles.add(id, surface, parent) {
                return false;
            }
            client.objects.insert(id, ObjectRole::Subsurface);
            true
        }
        _ => true,
    }
}

fn handle_subsurface_request(
    client: &mut WaylandClient,
    subsurface_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    let Some(surface) = client.subsurface_roles.surface(subsurface_id) else {
        // Destroying the wl_surface leaves this protocol object inert until release.
        if opcode == WL_SUBSURFACE_DESTROY && body.is_empty() {
            remove_object(client, subsurface_id);
            queue_delete_id(client, 1, subsurface_id);
        }
        return true;
    };
    let root = client.subsurface_roles.root(surface);
    let mut c = ParseCursor::new(body);
    match (opcode, body.len()) {
        (WL_SUBSURFACE_DESTROY, 0) => {
            remove_object(client, subsurface_id);
            queue_delete_id(client, 1, subsurface_id);
        }
        (1, 8) => {
            // Counted in the units of the surface it lies on.
            let (x, y) = surface_units(client, root)
                .pair_px((c.read_i32().unwrap(), c.read_i32().unwrap()));
            client.subsurface_roles.position(surface, x, y)
        }
        (2 | 3, 4) => return client.subsurface_roles.place(surface, c.read_u32().unwrap(), opcode == 2),
        (4 | 5, 0) => {
            if client.subsurface_roles.mode(surface, opcode == 4) && root != 0 {
                show_surface_buffer(client, root, None);
            }
        }
        _ => return false,
    }
    true
}

fn handle_data_device_manager_request(
    client: &mut WaylandClient,
    _manager_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_DATA_DEVICE_MANAGER_CREATE_DATA_SOURCE => {
            let mut cur = ParseCursor::new(body);
            let source_id = cur.read_u32().unwrap_or(0);
            if source_id == 0 {
                return false;
            }
            client.objects.insert(source_id, ObjectRole::DataSource);
            true
        }
        WL_DATA_DEVICE_MANAGER_GET_DATA_DEVICE => {
            let mut cur = ParseCursor::new(body);
            let data_device_id = cur.read_u32().unwrap_or(0);
            let _seat_id = cur.read_u32().unwrap_or(0);
            if data_device_id == 0 {
                return false;
            }
            client
                .objects
                .insert(data_device_id, ObjectRole::DataDevice);
            true
        }
        _ => true,
    }
}

fn handle_data_source_request(
    client: &mut WaylandClient,
    source_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    if opcode == WL_DATA_SOURCE_DESTROY {
        remove_object(client, source_id);
        client.data_sources.remove(&source_id);
        return true;
    }
    #[cfg(not(feature = "mac-graphics-workload"))]
    if opcode == WL_DATA_SOURCE_OFFER {
        return data_source_offer(client, source_id, body);
    }
    let _ = body;
    true
}

/// What a client does with the clipboard it was offered.
fn handle_data_offer_request(
    client: &mut WaylandClient,
    offer_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    #[cfg(not(feature = "mac-graphics-workload"))]
    match opcode {
        WL_DATA_OFFER_RECEIVE => return data_offer_receive(client, body),
        // The server gave the object its number, so the client says nothing
        // of it any more.
        WL_DATA_OFFER_DESTROY => remove_object(client, offer_id),
        _ => {}
    }
    let _ = (client, offer_id, opcode, body);
    true
}

fn handle_data_device_request(
    client: &mut WaylandClient,
    data_device_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    if opcode == WL_DATA_DEVICE_RELEASE {
        remove_object(client, data_device_id);
    }
    #[cfg(not(feature = "mac-graphics-workload"))]
    if opcode == WL_DATA_DEVICE_SET_SELECTION {
        let mut cur = ParseCursor::new(body);
        let (Some(source), Some(serial)) = (cur.read_u32(), cur.read_u32()) else {
            return false;
        };
        client.selection_request = Some((source, serial));
    }
    let _ = body;
    true
}

impl BufferState {
    fn byte_end(&self) -> Option<usize> {
        let offset = usize::try_from(self.offset).ok()?;
        let stride = usize::try_from(self.stride).ok()?;
        let row = usize::try_from(self.width).ok()?.checked_mul(4)?;
        let rows = usize::try_from(self.height).ok()?.checked_sub(1)?;
        if row == 0 || row > stride || offset % 4 != 0 || stride % 4 != 0
            || !matches!(self.format, WL_SHM_FORMAT_ARGB8888 | WL_SHM_FORMAT_XRGB8888) {
            return None;
        }
        offset.checked_add(rows.checked_mul(stride)?)?.checked_add(row)
    }
}

fn handle_shm_pool_request(
    client: &mut WaylandClient,
    pool_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_SHM_POOL_CREATE_BUFFER => {
            let mut cur = ParseCursor::new(body);
            let Some(buffer_id) = cur.read_u32() else {
                return false;
            };
            let (Some(offset), Some(width), Some(height), Some(stride), Some(format)) =
                (cur.read_i32(), cur.read_i32(), cur.read_i32(), cur.read_i32(), cur.read_u32())
            else { return false };
            let buffer = BufferState { pool_id, offset, width, height, stride, format,
                released_count: 0, destroyed: false };
            if buffer_id == 0 || client.objects.contains_key(&buffer_id)
                || client.buffers.contains_key(&buffer_id)
                || client.shm_pools.get(&pool_id).is_none_or(|p|
                    buffer.byte_end().is_none_or(|end| end > p.size.max(0) as usize)) {
                return false;
            }
            client.objects.insert(buffer_id, ObjectRole::Buffer);
            client.buffers.insert(buffer_id, buffer);
            if let Some(pool) = client.shm_pools.get_mut(&pool_id) {
                pool.buffer_count = pool.buffer_count.saturating_add(1);
            }
            true
        }
        WL_SHM_POOL_DESTROY => {
            // wl_shm_pool.destroy does not invalidate existing wl_buffer objects.
            remove_object(client, pool_id);
            true
        }
        WL_SHM_POOL_RESIZE => {
            let Some(new_size_raw) = ParseCursor::new(body).read_i32() else {
                return false;
            };
            let new_size = max(new_size_raw, 0);
            let old_size = client
                .shm_pools
                .get(&pool_id)
                .map(|pool| pool.size)
                .unwrap_or(0);
            if new_size < old_size {
                crate::serial_println!(
                    "[WAYLAND][SHM] resize shrink rejected pool_id={} old={} new={}",
                    pool_id,
                    old_size,
                    new_size
                );
                return false;
            }
            if let Some(pool) = client.shm_pools.get_mut(&pool_id) {
                pool.size = new_size;
            }
            if new_size > 0 {
                let _ = remap_shm_pool_for_resize(client, pool_id, new_size as usize);
            }
            true
        }
        _ => true,
    }
}

fn handle_buffer_request(client: &mut WaylandClient, buffer_id: u32, opcode: u16) -> bool {
    if opcode != WL_BUFFER_DESTROY {
        return true;
    }
    remove_object(client, buffer_id);
    true
}

fn handle_surface_request(
    client: &mut WaylandClient,
    now_ms: u64,
    surface_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        WL_SURFACE_DESTROY => {
            remove_object(client, surface_id);
            true
        }
        WL_SURFACE_ATTACH => {
            let mut cur = ParseCursor::new(body);
            let buffer_id = cur.read_u32().unwrap_or(0);
            let _ = cur.read_i32();
            let _ = cur.read_i32();
            let mut old_pending = None;
            let mut first_attach = false;
            if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                first_attach = surface.commit_count == 0
                    && !surface.pending_has_attach
                    && !surface.has_current_buffer;
                if surface.pending_has_attach && surface.pending_buffer != 0 {
                    old_pending = Some(surface.pending_buffer);
                }
                surface.pending_buffer = buffer_id;
                surface.pending_has_attach = true;
            }
            if let Some(old_buffer) = old_pending {
                if old_buffer != buffer_id {
                    maybe_finalize_buffer(client, old_buffer);
                }
            }
            if first_attach {
                dispatch_phase_hook_first_surface_attach(client, now_ms, surface_id, buffer_id);
            }
            true
        }
        WL_SURFACE_FRAME => {
            let mut cur = ParseCursor::new(body);
            let callback_id = cur.read_u32().unwrap_or(0);
            if callback_id != 0 {
                client.objects.insert(callback_id, ObjectRole::Callback);
                if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                    surface.frame_callback = callback_id;
                    surface.has_frame_callback = true;
                }
            }
            true
        }
        WL_SURFACE_COMMIT => {
            surface_commit(client, now_ms, surface_id);
            true
        }
        WL_SURFACE_SET_INPUT_REGION => {
            let region = read_u32_at(body, 0).unwrap_or(0);
            // No region is all of the surface; an empty one is none of it.
            let input = if region == 0 {
                None
            } else {
                Some(client.regions.get(&region).copied().flatten().unwrap_or(Rect {
                    x: 0,
                    y: 0,
                    w: 0,
                    h: 0,
                }))
            };
            if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                surface.pending_input = Some(input);
            }
            true
        }
        // `damage` counts in the surface's units and `damage_buffer` in the
        // buffer's pixels: at scale one both are the same pixels.
        WL_SURFACE_DAMAGE | WL_SURFACE_DAMAGE_BUFFER => {
            let Some(rect) = read_rect(body) else {
                return false;
            };
            let units = if opcode == WL_SURFACE_DAMAGE {
                surface_units(client, surface_id)
            } else {
                SurfaceUnits::PIXELS
            };
            if rect.w > 0 && rect.h > 0
                && let Some(surface) = client.surfaces.get_mut(&surface_id)
            {
                let rect = units.cover_px(rect);
                surface.pending_damage = Some(rect_around(surface.pending_damage, rect));
            }
            true
        }
        WL_SURFACE_SET_BUFFER_SCALE => set_buffer_scale(client, surface_id, body),
        _ => true,
    }
}

fn ensure_shm_pool_mapped(pool: &mut ShmPoolState) -> bool {
    if pool.fd < 0 || pool.size <= 0 {
        return false;
    }
    // The client owns the backing file and may seal its exact length.
    // mmap rounds the last page itself. DisplayOS only reads the pixels.
    let want = pool.size as usize;
    if pool.map_addr != 0 && pool.map_len >= want {
        return true;
    }
    if pool.map_addr != 0 && pool.map_len != 0 {
        return false;
    }
    match unix_socket::map_received(pool.fd, want) {
        Ok(addr) => {
            pool.map_addr = addr;
            pool.map_len = want;
            true
        }
        Err(err) => {
            crate::serial_println!(
                "[WAYLAND][SHM] mmap failed fd={} size={} err={:?}",
                pool.fd,
                pool.size,
                err
            );
            false
        }
    }
}

fn surface_current_buffer_id(surface: &SurfaceState) -> Option<u32> {
    if surface.has_current_buffer && surface.current_buffer != 0 {
        Some(surface.current_buffer)
    } else {
        None
    }
}

fn surface_pending_buffer_id(surface: &SurfaceState) -> Option<u32> {
    if surface.pending_has_attach && surface.pending_buffer != 0 {
        Some(surface.pending_buffer)
    } else {
        None
    }
}

fn surface_references_buffer(surface: &SurfaceState, buffer_id: u32) -> bool {
    surface_current_buffer_id(surface) == Some(buffer_id)
        || surface_pending_buffer_id(surface) == Some(buffer_id)
}

fn buffer_is_referenced(client: &WaylandClient, buffer_id: u32) -> bool {
    client
        .surfaces
        .values()
        .any(|surface| surface_references_buffer(surface, buffer_id))
}

fn maybe_cleanup_shm_pool(client: &mut WaylandClient, pool_id: u32) {
    let Some(pool) = client.shm_pools.get(&pool_id).copied() else {
        return;
    };
    if !pool.destroyed || pool.buffer_count != 0 {
        return;
    }
    if let Some(pool) = client.shm_pools.remove(&pool_id) {
        queue_delete_id(client, 1, pool_id);
        // A channel pool (no descriptor) is the channel's page; keep it mapped.
        if pool.fd >= 0 && pool.map_addr != 0 && pool.map_len != 0 {
            let _ = unix_socket::unmap_received(pool.map_addr, pool.map_len);
        }
        if pool.fd >= 0 {
            let _ = unix_socket::close(pool.fd);
        }
    }
}

fn release_current_buffer(client: &mut WaylandClient, buffer_id: u32) {
    if client.surfaces.values().any(|s| surface_current_buffer_id(s) == Some(buffer_id)) {
        return;
    }
    if let Some(buf) = client.buffers.get_mut(&buffer_id) {
        buf.released_count = buf.released_count.saturating_add(1);
        if !buf.destroyed {
            queue_event(client, buffer_id, WL_BUFFER_EVT_RELEASE, &[]);
        }
    }
    maybe_finalize_buffer(client, buffer_id);
}

fn maybe_finalize_buffer(client: &mut WaylandClient, buffer_id: u32) {
    let Some(buf) = client.buffers.get(&buffer_id).copied() else {
        return;
    };
    if !buf.destroyed || buffer_is_referenced(client, buffer_id) {
        return;
    }
    let pool_id = buf.pool_id;
    client.buffers.remove(&buffer_id);
    queue_delete_id(client, 1, buffer_id);
    if let Some(pool) = client.shm_pools.get_mut(&pool_id) {
        pool.buffer_count = pool.buffer_count.saturating_sub(1);
    }
    maybe_cleanup_shm_pool(client, pool_id);
}

fn remap_shm_pool_for_resize(client: &mut WaylandClient, pool_id: u32, want: usize) -> bool {
    let Some(pool) = client.shm_pools.get(&pool_id).copied() else {
        return false;
    };
    if pool.fd < 0 {
        return false;
    }
    if pool.map_addr == 0 || pool.map_len == 0 {
        if let Some(pool_mut) = client.shm_pools.get_mut(&pool_id) {
            return ensure_shm_pool_mapped(pool_mut);
        }
        return false;
    }
    if pool.map_len >= want {
        return true;
    }
    let mut active = Vec::new();
    for surface in client.surfaces.values() {
        if !surface.mapped {
            continue;
        }
        let Some(buffer_id) = surface_current_buffer_id(surface) else {
            continue;
        };
        let Some(buf) = client.buffers.get(&buffer_id) else {
            continue;
        };
        if buf.pool_id != pool_id {
            continue;
        }
        if surface.xdg_surface_id == 0 {
            continue;
        }
        let toplevel_id = client
            .xdg_surfaces
            .get(&surface.xdg_surface_id)
            .map(|xdg| xdg.toplevel_id)
            .unwrap_or(0);
        if toplevel_id == 0 {
            continue;
        }
        let window_id = client
            .toplevels
            .get(&toplevel_id)
            .map(|top| top.window_id())
            .unwrap_or(0);
        active.push((toplevel_id, buffer_id, window_id));
    }
    let Ok(new_addr) = unix_socket::map_received(pool.fd, want) else {
        crate::serial_println!(
            "[WAYLAND][SHM] resize remap failed pool_id={} old_len={} want={}",
            pool_id,
            pool.map_len,
            want
        );
        return false;
    };
    for (_, _, window_id) in active.iter().copied() {
        if window_id != 0 {
            crate::ui::compositor::clear_external_surface(window_id);
        }
    }
    // A popup shows its buffer from the same pool without a toplevel.
    let popups: Vec<(u16, u32)> = client
        .popups
        .values()
        .filter_map(|popup| {
            let surface = client.surfaces.get(&popup.wl_surface_id)?;
            let buffer = client.buffers.get(&surface_current_buffer_id(surface)?)?;
            (popup.visible && buffer.pool_id == pool_id)
                .then(|| Some((popup.window?.id(), popup.wl_surface_id)))?
        })
        .collect();
    for (window_id, _) in popups.iter().copied() {
        crate::ui::compositor::clear_external_surface(window_id);
    }
    if let Some(pool_mut) = client.shm_pools.get_mut(&pool_id) {
        pool_mut.map_addr = new_addr;
        pool_mut.map_len = want;
    } else {
        let _ = unix_socket::unmap_received(new_addr, want);
        return false;
    }
    for (toplevel_id, buffer_id, _) in active.into_iter() {
        draw_toplevel_from_buffer(client, toplevel_id, buffer_id, false);
    }
    for (_, wl_surface_id) in popups {
        show_surface_buffer(client, wl_surface_id, None);
    }
    let _ = unix_socket::unmap_received(pool.map_addr, pool.map_len);
    true
}

/// The committed buffer already contains the client's decoration. Until an
/// explicit server-decoration negotiation exists, no outer chrome is added.
#[cfg(feature = "mac-graphics-workload")]
fn fit_toplevel_window_to_buffer(window_id: u16, buf_w: i32, buf_h: i32) {
    if crate::ui::compositor::is_maximized(window_id) {
        // The shell owns tile placement even when a client commits a smaller buffer.
        return;
    }
    let Some(rect) = crate::ui::compositor::get_window_rect(window_id) else {
        return;
    };
    let (max_w, max_h) = crate::drivers::framebuffer::fb_size()
        .map(|(w, h)| (w as i32, h as i32))
        .unwrap_or((i32::MAX, i32::MAX));
    let w = buf_w.max(1).min(max_w);
    let h = buf_h.max(1).min(max_h);
    if rect.w == w && rect.h == h {
        return;
    }
    let _ = crate::ui::compositor::set_window_rect(
        window_id,
        Rect {
            x: rect.x,
            y: rect.y,
            w,
            h,
        },
    );
}

fn draw_toplevel_from_buffer(
    client: &mut WaylandClient,
    toplevel_id: u32,
    buffer_id: u32,
    committed: bool,
) {
    #[cfg(feature = "mac-graphics-workload")]
    draw_owned_toplevel_from_buffer(client, toplevel_id, buffer_id, committed);
    #[cfg(not(feature = "mac-graphics-workload"))]
    {
        let _ = (committed, buffer_id);
        draw_external_toplevel_from_buffer(client, toplevel_id, None);
    }
}

/// Shows a toplevel's buffer where its client keeps it: no pixel is copied.
fn draw_external_toplevel_from_buffer(
    client: &mut WaylandClient,
    toplevel_id: u32,
    opening: Option<Rect>,
) {
    let Some(wl_surface_id) = client.toplevels.get(&toplevel_id).map(|t| t.wl_surface_id) else {
        return;
    };
    if !show_surface_buffer(client, wl_surface_id, opening) {
        return;
    }
    // The first frame of a panel's new client is on screen: the window the
    // gone client left can go.
    if crate::ui::window::panel_dock::is_panel_app_id(client.app_id_label())
        && let Some(window) = client.toplevels.get(&toplevel_id).map(|t| t.window_id())
    {
        crate::ui::window::panel_dock::shown(client.app_id_label(), window);
    }
    if crate::ui::window::panel_dock::is_panel_app_id(client.app_id_label())
        && let Some(held) = crate::ui::window::panel_dock::adopt(
            client.app_id_label(),
            crate::orchestrator::monotonic_ms(),
        )
    {
        retire_toplevel_window(held.client, held.object, Some(held.lease));
        drop(held);
    }
    if !client.first_frame_ready_logged {
        client.first_frame_ready_logged = true;
        let xdg_surface_id = client
            .surfaces
            .get(&wl_surface_id)
            .map(|surface| surface.xdg_surface_id)
            .unwrap_or(0);
        wayland_ladder_log_first_frame_ready(client, wl_surface_id, xdg_surface_id, toplevel_id);
    }
}

#[cfg(feature = "mac-graphics-workload")]
fn draw_owned_toplevel_from_buffer(
    client: &mut WaylandClient,
    toplevel_id: u32,
    buffer_id: u32,
    committed: bool,
) {
    use libos_common::mac_graphics_gtk_surface::{GtkSurfaceV1, ShmSpanV1};
    use sha2::Digest;
    let Some((window_id, surface_id)) = client
        .toplevels
        .get(&toplevel_id)
        .map(|t| (t.window_id(), t.wl_surface_id))
    else {
        return;
    };
    let Some(buf) = client.buffers.get(&buffer_id).copied() else {
        return;
    };
    if window_id == 0
        || buf.offset < 0
        || buf.width <= 0
        || buf.height <= 0
        || buf.stride <= 0
        || !matches!(buf.format, WL_SHM_FORMAT_ARGB8888 | WL_SHM_FORMAT_XRGB8888)
    {
        return;
    }
    let Some(pool) = client.shm_pools.get_mut(&buf.pool_id) else {
        return;
    };
    // A destroyed pool is retained until its live wl_buffers retire. It is
    // legal to consume those buffers after wl_shm_pool.destroy.
    if !ensure_shm_pool_mapped(pool) {
        return;
    }
    let span = ShmSpanV1 {
        offset: buf.offset as u32,
        width: buf.width as u32,
        height: buf.height as u32,
        stride: buf.stride as u32,
        pool_len: pool.map_len as u64,
    };
    if !span.valid() {
        return;
    }
    let Some(address) = pool.map_addr.checked_add(span.offset as usize) else {
        return;
    };
    if address % 4 != 0
        || address
            .checked_add(span.stride as usize * span.height as usize)
            .is_none()
    {
        return;
    }
    fit_toplevel_window_to_buffer(window_id, buf.width, buf.height);
    let mut digest = None;
    // Failure evidence only: the GTK client's owned pixels are copied while
    // the window backing is held, then bound to the canonical receipt below.
    #[cfg(feature = "mac-graphics-interaction12")]
    let raster_candidate = client.app_id_label() == crate::runtime::tasks::mac_graphics_gtk::APP_ID;
    #[cfg(feature = "mac-graphics-interaction12")]
    let mut raster_token = None;
    let copied = crate::ui::compositor::with_window_mut(window_id, |win| {
        if !win
            .owner
            .is_some_and(|lease| lease.belongs_to(client.tag, toplevel_id))
            || !crate::ui::window::surface_realloc(win, buf.width, buf.height)
        {
            return false;
        }
        win.ext = None;
        let Some(alpha) = crate::ui::window::owned_alpha::OwnedSurfaceAlpha::from_shm(buf.format)
        else {
            return false;
        };
        win.owned_alpha = alpha;
        let Some(pixels) = crate::ui::window::surf_slice_mut(win.surf_off, win.surf_w, win.surf_h)
        else {
            return false;
        };
        for y in 0..span.height as usize {
            for x in 0..span.width as usize {
                let source = (address + y * span.stride as usize + x * 4) as *const u32;
                let raw = unsafe { core::ptr::read_volatile(source) };
                let pixel = alpha.normalize(raw);
                pixels[y * span.width as usize + x] = pixel;
            }
        }
        digest = Some(crate::runtime::tasks::mac_graphics_pixels::bgra_digest(
            pixels,
        ));
        #[cfg(feature = "mac-graphics-interaction12")]
        if raster_candidate {
            raster_token =
                crate::runtime::tasks::mac_graphics_interaction_contract::stage_owned_raster(
                    pixels,
                    span.width,
                    span.height,
                    span.stride,
                    buf.format,
                    digest.unwrap(),
                );
        }
        true
    });
    if !copied {
        return;
    }
    let Some(digest) = digest else {
        return;
    };
    if committed {
        if let Ok(Some(spawn)) = crate::runtime::tasks::mac_graphics_gtk::spawn_ready() {
            // Only actual peer credentials, with existing verified thread to
            // process resolution, can bind this commit to the spawned child.
            let peer = if client.peer_pid == spawn.response.pid {
                Some(client.peer_pid)
            } else {
                libos_common::process_identity::tgid_of(client.peer_pid)
            };
            if peer == Some(spawn.response.pid)
                && client.app_id_label() == crate::runtime::tasks::mac_graphics_gtk::APP_ID
            {
                if let Some(surface) = client.surfaces.get(&surface_id) {
                    if let Some(xdg) = client.xdg_surfaces.get(&surface.xdg_surface_id) {
                        let _canonical_publication =
                            crate::runtime::tasks::mac_graphics_gtk::note_owned_surface(
                                GtkSurfaceV1 {
                                    source_namespace: spawn.identity.namespace,
                                    pid: spawn.response.pid,
                                    client_tag: client.tag,
                                    peer_pid: peer.unwrap(),
                                    peer_uid: client.peer_uid,
                                    peer_gid: client.peer_gid,
                                    window_id: u32::from(window_id),
                                    surface_id,
                                    xdg_surface_id: surface.xdg_surface_id,
                                    toplevel_id,
                                    buffer_id,
                                    pool_id: buf.pool_id,
                                    format: buf.format,
                                    span,
                                    configured_serial: xdg.configured_serial,
                                    acked_serial: xdg.acked_serial,
                                    commit_sequence: u64::from(surface.commit_count),
                                    owned_revision: 1,
                                    request_seq: spawn.binding.request_seq,
                                    request_trace: spawn.binding.request_trace,
                                    launch_digest: spawn.identity.launch_digest,
                                    entry_digest: spawn.identity.entry_digest,
                                    pixels_bgra_digest: digest,
                                    app_id_digest: sha2::Sha256::digest(
                                        client.app_id_label().as_bytes(),
                                    )
                                    .into(),
                                },
                            );
                        #[cfg(feature = "mac-graphics-interaction12")]
                        if let Some(receipt) = _canonical_publication {
                            mac_interaction_commit_owned(client, receipt);
                            if let Some(token) = raster_token.as_ref() {
                                mac_interaction_bind_owned_raster(client, token, &receipt);
                            }
                            // Same actual commit, normalized revision and retained owned pixels.
                            // The compositor/SURFACE publication guards above have ended;
                            // this client remains borrowed under the existing WAYLAND_RUNTIME guard.
                            // This observer keeps failure sticky in the same client's
                            // interaction owner; its polling port rejects that state.
                            let _ = mac_interaction_note_owned(client, receipt);
                        }
                    }
                }
            }
        }
    }
}

fn finish_surface_frame_callback(client: &mut WaylandClient, callback_id: u32, now_ms: u64) {
    let mut payload = Vec::new();
    push_u32(&mut payload, wayland_callback_data(now_ms));
    queue_event(client, callback_id, WL_CALLBACK_EVT_DONE, payload.as_slice());
    queue_delete_id(client, 1, callback_id);
    remove_object(client, callback_id);
}

/// A newly mapped window is represented by particles until its first actual
/// content frame. A flush of those particles cannot retire a wl_shm callback.
#[derive(Clone, Copy)]
struct DeferredSurfaceFrame {
    callback: u32,
    cursor_commit: Option<(u32,u32)>,
    window: u16,
    generation: u64,
    ordinal: u64,
    veiled: bool,
    /// Without a GPU frame to follow: when the next frame is due.
    due_ms: u64,
}

fn deliver_completed_frame_callbacks(client: &mut WaylandClient, now_ms: u64) {
    if client.deferred_frame_callbacks.is_empty() {
        return;
    }
    let native = crate::drivers::virtio_gpu::dawn_grains_available();
    let last = crate::drivers::virtio_gpu::latest_dawn_submission();
    // A covered surface must not hold back the client's other windows.
    for _ in 0..client.deferred_frame_callbacks.len() {
        let Some(mut pending) = client.deferred_frame_callbacks.pop_front() else { break };
        if native && let Some((surface,commit)) = pending.cursor_commit
            && client.cursor_request.is_some_and(|r|r.surface==surface && r.fallback.is_none_or(|(n,_)|n!=commit))
            && !crate::drivers::virtio_gpu::cursor_presented(client.tag,surface,commit)
            && client.surfaces.get(&surface).and_then(surface_current_buffer_id)
                .and_then(|b|client.buffers.get(&b)).is_some_and(|b|(1..=64).contains(&b.width) && (1..=64).contains(&b.height)) {
            client.deferred_frame_callbacks.push_back(pending);
            continue;
        }
        let veiled = native && crate::ui::window::shell_fx_veils(pending.window);
        if veiled {
            pending.veiled = true;
        } else if native && pending.veiled {
            if let Some((generation, ordinal)) = crate::drivers::virtio_gpu::dawn_frame_callback_frontier() {
                pending.generation = generation;
                pending.ordinal = ordinal;
                pending.veiled = false;
                crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("wayland-window-revealed"));
            }
        } else if !native && now_ms < pending.due_ms {
            // Not due yet.
        } else if !native || last.is_some_and(|frame|
            frame.generation != pending.generation || frame.ordinal > pending.ordinal
        ) {
            finish_surface_frame_callback(client, pending.callback, now_ms);
            continue;
        }
        client.deferred_frame_callbacks.push_back(pending);
    }
}

fn surface_commit(client: &mut WaylandClient, now_ms: u64, surface_id: u32) {
    #[cfg(feature = "mac-graphics-interaction12")]
    mac_interaction_commit_started(client, surface_id, now_ms);
    let mut callback_to_fire = None;
    let mut buffer_to_release = None;
    let mut draw_buffer = None;
    let mut xdg_surface_id = 0u32;
    let mut first_commit = false;
    let scale = client.scale;
    let mut units = SurfaceUnits::PIXELS;
    let changed = client.surfaces.get(&surface_id)
        .is_some_and(|s| s.pending_has_attach || s.pending_damage.is_some()
            || s.pending_source.is_some());
    if let Some(surface) = client.surfaces.get_mut(&surface_id) {
        first_commit = surface.commit_count == 0;
        surface.commit_count = surface.commit_count.saturating_add(1);
        if surface.pending_has_attach {
            let new_buffer = surface.pending_buffer;
            let old_buffer = surface_current_buffer_id(surface);
            surface.pending_has_attach = false;
            surface.pending_buffer = 0;
            surface.current_buffer = new_buffer;
            surface.has_current_buffer = new_buffer != 0;
            if let Some(old_id) = old_buffer {
                if old_id != new_buffer {
                    buffer_to_release = Some(old_id);
                }
            }
        }
        if let Some(current) = surface_current_buffer_id(surface) {
            draw_buffer = Some(current);
        } else {
            surface.mapped = false;
        }
        // What the client said in its units becomes pixels with the scale
        // this commit leaves the surface at.
        units = latch_surface_scale(scale, surface);
        if let Some(input) = surface.pending_input.take() {
            surface.input = input.map(|rect| units.rect_px(rect));
        }
        if surface.has_frame_callback {
            callback_to_fire = Some(surface.frame_callback);
            surface.has_frame_callback = false;
            surface.frame_callback = 0;
        }
        xdg_surface_id = surface.xdg_surface_id;
    }
    client.commit_total = client.commit_total.saturating_add(1);
    if first_commit {
        dispatch_phase_hook_first_surface_commit(client, now_ms, surface_id);
    }
    let mut ready_for_display = draw_buffer.is_some();
    // A window that is shown goes on being shown with what its client commits
    // while a new configure is on its way to it.
    let mut display = ready_for_display;
    let mut opening = None;
    let mut toplevel_id = 0u32;
    let mut popup_id = 0u32;
    let mut map_ready_transition = false;
    let mut commit_after_ack_event = None;
    if xdg_surface_id != 0 {
        toplevel_id = client
            .xdg_surfaces
            .get(&xdg_surface_id)
            .map(|xdg| xdg.toplevel_id)
            .unwrap_or(0);
        if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
            popup_id = xdg.popup_id;
            if let Some(geometry) = xdg.pending_geometry.take() {
                xdg.geometry = Some(units.rect_px(geometry));
            }
        }
        let send_initial_configure = client
            .xdg_surfaces
            .get(&xdg_surface_id)
            .map(|xdg| !xdg.initial_configure_sent)
            .unwrap_or(false);
        if send_initial_configure {
            let _ = queue_xdg_configure_pair(client, now_ms, xdg_surface_id, toplevel_id, true);
        } else {
            let initial_configure_still_pending = client.xdg_configure_pending_bytes != 0;
            let recover_post_initial_commit_configure = first_commit
                && client
                    .xdg_surfaces
                    .get(&xdg_surface_id)
                    .map(|xdg| {
                        xdg.initial_configure_sent
                            && xdg.acked_serial == 0
                            && xdg.configured_serial != 0
                            && xdg.toplevel_id != 0
                            && !initial_configure_still_pending
                    })
                    .unwrap_or(false);
            if recover_post_initial_commit_configure {
                let _ =
                    queue_xdg_configure_pair(client, now_ms, xdg_surface_id, toplevel_id, false);
            }
        }
        let can_map = client
            .xdg_surfaces
            .get(&xdg_surface_id)
            .map(|xdg| {
                xdg.initial_configure_sent
                    && xdg.acked_serial != 0
                    && xdg.acked_serial == xdg.configured_serial
            })
            .unwrap_or(false);
        ready_for_display = draw_buffer.is_some() && can_map;
        let shown = client.toplevels.get(&toplevel_id).is_some_and(|top| top.visible)
            || client.popups.get(&popup_id).is_some_and(|popup| popup.visible);
        display = ready_for_display
            || (draw_buffer.is_some() && shown && !cfg!(feature = "mac-graphics-workload"));
        if popup_id != 0 {
            display = ensure_popup_window(client, popup_id, display) && display;
        } else {
            if display && !shown && !cfg!(feature = "mac-graphics-workload") {
                opening = Some(opening_rect(client, toplevel_id));
            }
            display = ensure_toplevel_window(client, toplevel_id, display, opening) && display;
        }
        ready_for_display &= display;
        if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
            let was_mapped_ready = xdg.mapped_ready;
            xdg.configured = can_map;
            xdg.mapped_ready = ready_for_display;
            map_ready_transition = !was_mapped_ready && ready_for_display;
            if can_map && !xdg.commit_after_ack_seen {
                xdg.commit_after_ack_seen = true;
                commit_after_ack_event = Some((surface_id, xdg_surface_id, xdg.acked_serial));
            }
        }
    }
    if let Some((surface_id, xdg_surface_id, acked_serial)) = commit_after_ack_event {
        client.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::CommitAfterAckSeen,
            surface_id,
            xdg_surface_id,
            acked_serial,
        );
    }
    if map_ready_transition {
        dispatch_phase_hook_map_ready_transition(
            client,
            now_ms,
            surface_id,
            xdg_surface_id,
            toplevel_id,
        );
    }
    if let Some(surface) = client.surfaces.get_mut(&surface_id) {
        surface.mapped = display;
    }
    if ready_for_display {
        client.ime_events = client.ime_events.saturating_add(1);
    }
    let child = client.subsurface_roles.contains(&surface_id);
    let image = if child && changed {
        if draw_buffer.is_some() {
            copy_surface_pixels(client, surface_id).map(|p| Some(alloc::sync::Arc::new(p)))
        } else { Some(None) }
    } else { None };
    if child && image.is_some() && let Some(surface) = client.surfaces.get_mut(&surface_id) {
        surface.pending_damage = None;
    }
    let applied = client.subsurface_roles.commit(surface_id, image);
    if child && applied {
        let root = client.subsurface_roles.root(surface_id);
        if client.surfaces.get(&root).is_some_and(|s| s.mapped) {
            show_surface_buffer(client, root, None);
        }
    }
    if popup_id != 0 {
        if display {
            show_surface_buffer(client, surface_id, None);
        }
    } else if xdg_surface_id != 0 && toplevel_id != 0 {
        if display {
            if let Some(opened) = opening {
                draw_external_toplevel_from_buffer(client, toplevel_id, opening);
                settle_opened_window(client, toplevel_id, opened);
            } else if let Some(buffer_id) = draw_buffer {
                draw_toplevel_from_buffer(client, toplevel_id, buffer_id, true);
            }
        } else if let Some(top) = client.toplevels.get(&toplevel_id) {
            if top.window_id() != 0 {
                crate::ui::compositor::clear_external_surface(top.window_id());
            }
        }
    }
    if let Some(callback) = callback_to_fire {
        if ready_for_display && let Some((generation, ordinal)) =
            crate::drivers::virtio_gpu::dawn_frame_callback_frontier()
            && client.deferred_frame_callbacks.try_reserve(1).is_ok()
        {
            let window = client.toplevels.get(&toplevel_id).map_or(0, ToplevelState::window_id);
            client.deferred_frame_callbacks.push_back(DeferredSurfaceFrame {
                callback, window, generation, ordinal,
                cursor_commit: client.cursor_roles.contains(&surface_id).then(||(surface_id,client.surfaces[&surface_id].commit_count)),
                veiled: crate::ui::window::shell_fx_veils(window),
                due_ms: 0,
            });
            if cfg!(feature = "dawn-virgl-motion") {
                crate::trace::klog2::emit_app_effect_observed(ordinal, 0x4457_0004, 1, surface_id, callback);
            }
            crate::ui::runtime::request_render(crate::ui::runtime::RenderRequest::dirty("wayland-frame"));
        } else if display
            && !cfg!(feature = "mac-graphics-workload")
            && client.deferred_frame_callbacks.try_reserve(1).is_ok()
        {
            client.deferred_frame_callbacks.push_back(DeferredSurfaceFrame {
                callback, window: 0, generation: 0, ordinal: 0, cursor_commit: None, veiled: false,
                due_ms: now_ms.saturating_add(CLIENT_FRAME_MS),
            });
        } else {
            finish_surface_frame_callback(client, callback, now_ms);
        }
    }
    if let Some(buffer_id) = buffer_to_release {
        release_current_buffer(client, buffer_id);
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    mac_interaction_commit_returned(client);
}

fn handle_xdg_wm_base_request(
    client: &mut WaylandClient,
    now_ms: u64,
    wm_base_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        XDG_WM_BASE_DESTROY => {
            remove_object(client, wm_base_id);
            true
        }
        XDG_WM_BASE_CREATE_POSITIONER => {
            let mut cur = ParseCursor::new(body);
            let id = cur.read_u32().unwrap_or(0);
            if id != 0 {
                client.objects.insert(id, ObjectRole::Positioner);
                client.positioners.insert(id, Default::default());
            }
            true
        }
        XDG_WM_BASE_GET_XDG_SURFACE => {
            let mut cur = ParseCursor::new(body);
            let xdg_surface_id = cur.read_u32().unwrap_or(0);
            let surface_id = cur.read_u32().unwrap_or(0);
            client.note_xdg_get_xdg_surface_attempt(surface_id, xdg_surface_id);
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_xdg_surface outcome=attempt wm_base_id={} xdg_surface_id={} wl_surface_id={} attempts={}",
                client.tag,
                request_log_pid(client),
                wm_base_id,
                xdg_surface_id,
                surface_id,
                client.xdg_get_xdg_surface_attempt_count
            );
            if xdg_surface_id == 0 || surface_id == 0 {
                client.note_xdg_get_xdg_surface_malformed();
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_xdg_surface outcome=malformed wm_base_id={} xdg_surface_id={} wl_surface_id={} body_len={} malformed={}",
                    client.tag,
                    request_log_pid(client),
                    wm_base_id,
                    xdg_surface_id,
                    surface_id,
                    body.len(),
                    client.xdg_get_xdg_surface_malformed_count
                );
                return false;
            }
            let reject_reason = if client.objects.get(&wm_base_id) != Some(&ObjectRole::XdgWmBase) {
                Some("wm_base_object_missing")
            } else if client.objects.get(&surface_id) != Some(&ObjectRole::Surface) {
                Some("unknown_wl_surface_object")
            } else if client.objects.contains_key(&xdg_surface_id)
                || client.xdg_surfaces.contains_key(&xdg_surface_id)
            {
                Some("duplicate_new_id")
            } else if client.subsurface_roles.contains(&surface_id) {
                Some("wl_surface_has_subsurface_role")
            } else if client.cursor_roles.contains(&surface_id) {
                Some("surface_has_cursor_role")
            } else if !client.surfaces.contains_key(&surface_id) {
                Some("missing_wl_surface_state")
            } else {
                None
            };
            if let Some(reason) = reject_reason {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_xdg_surface outcome=rejected proof_source=structured proof_status=rejected reason={} wm_base_id={} xdg_surface_id={} wl_surface_id={}",
                    client.tag,
                    request_log_pid(client),
                    reason,
                    wm_base_id,
                    xdg_surface_id,
                    surface_id
                );
                return false;
            }
            if let Err(err) = wayland_note_xdg_surface_created(
                &mut client.display_session,
                WaylandSurfaceRef::new(client.tag, surface_id),
            ) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_xdg_surface outcome=rejected proof_source=structured proof_status=rejected reason=adapter_error err={:?} wm_base_id={} xdg_surface_id={} wl_surface_id={}",
                    client.tag,
                    request_log_pid(client),
                    err,
                    wm_base_id,
                    xdg_surface_id,
                    surface_id
                );
                return false;
            }
            client.note_xdg_get_xdg_surface_accepted(surface_id, xdg_surface_id);
            let first_get_xdg_surface = !client.xdg_surfaces.contains_key(&xdg_surface_id);
            client
                .objects
                .insert(xdg_surface_id, ObjectRole::XdgSurface);
            client.inherit_resource_version(wm_base_id, xdg_surface_id);
            client.xdg_surfaces.insert(
                xdg_surface_id,
                XdgSurfaceState {
                    wm_base_id,
                    wl_surface_id: surface_id,
                    ..XdgSurfaceState::default()
                },
            );
            if let Some(surface) = client.surfaces.get_mut(&surface_id) {
                surface.xdg_surface_id = xdg_surface_id;
            }
            #[cfg(feature = "mac-graphics-interaction12")]
            crate::runtime::tasks::mac_graphics_gtk::observe_startup_milestone(
                client.peer_pid,
                client.tag,
                1,
            );
            wayland_log!(
                "[WAYLAND] req get_xdg_surface tag={} pid={} wm_base_id={} wl_surface_id={} xdg_surface_id={}",
                client.tag,
                request_log_pid(client),
                wm_base_id,
                surface_id,
                xdg_surface_id
            );
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=get_xdg_surface outcome=accepted proof_source=structured proof_status=accepted wm_base_id={} wl_surface_id={} xdg_surface_id={} accepted={}",
                client.tag,
                request_log_pid(client),
                client.tag,
                wm_base_id,
                surface_id,
                xdg_surface_id,
                client.xdg_get_xdg_surface_accepted_count
            );
            if first_get_xdg_surface {
                dispatch_phase_hook_first_get_xdg_surface(
                    client,
                    now_ms,
                    wm_base_id,
                    surface_id,
                    xdg_surface_id,
                );
            }
            true
        }
        XDG_WM_BASE_PONG => {
            let serial = ParseCursor::new(body).read_u32().unwrap_or(0);
            wayland_ladder_log_xdg_ping_pong(client, wm_base_id, serial);
            preedit_pong(client, serial);
            true
        }
        _ => true,
    }
}

fn handle_xdg_surface_request(
    client: &mut WaylandClient,
    now_ms: u64,
    xdg_surface_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        XDG_SURFACE_DESTROY => {
            remove_object(client, xdg_surface_id);
            true
        }
        XDG_SURFACE_GET_TOPLEVEL => {
            let mut cur = ParseCursor::new(body);
            let toplevel_id = cur.read_u32().unwrap_or(0);
            let attempt_wl_surface_id = client
                .xdg_surfaces
                .get(&xdg_surface_id)
                .map(|xdg| xdg.wl_surface_id)
                .unwrap_or(0);
            let attempt_wm_base_id = client
                .xdg_surfaces
                .get(&xdg_surface_id)
                .map(|xdg| xdg.wm_base_id)
                .unwrap_or(0);
            client.note_xdg_get_toplevel_attempt(xdg_surface_id, toplevel_id);
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=attempt wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} attempts={}",
                client.tag,
                request_log_pid(client),
                attempt_wm_base_id,
                attempt_wl_surface_id,
                xdg_surface_id,
                toplevel_id,
                client.xdg_get_toplevel_attempt_count
            );
            if toplevel_id == 0 {
                client.note_xdg_get_toplevel_malformed();
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=malformed wl_surface_id={} xdg_surface_id={} toplevel_id={} body_len={} malformed={}",
                    client.tag,
                    request_log_pid(client),
                    attempt_wl_surface_id,
                    xdg_surface_id,
                    toplevel_id,
                    body.len(),
                    client.xdg_get_toplevel_malformed_count
                );
                return false;
            }
            if client.objects.get(&xdg_surface_id) != Some(&ObjectRole::XdgSurface) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=xdg_surface_object_missing wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                    client.tag,
                    request_log_pid(client),
                    attempt_wl_surface_id,
                    xdg_surface_id,
                    toplevel_id
                );
                return false;
            }
            let wl_surface_id = match client.xdg_surfaces.get(&xdg_surface_id) {
                Some(xdg) if xdg.wl_surface_id == 0 => {
                    crate::serial_println!(
                        "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=missing_wl_surface wl_surface_id=0 xdg_surface_id={} toplevel_id={}",
                        client.tag,
                        request_log_pid(client),
                        xdg_surface_id,
                        toplevel_id
                    );
                    return false;
                }
                Some(xdg) if xdg.toplevel_id != 0 => {
                    crate::serial_println!(
                        "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=duplicate_role wl_surface_id={} xdg_surface_id={} toplevel_id={} existing_toplevel_id={}",
                        client.tag,
                        request_log_pid(client),
                        xdg.wl_surface_id,
                        xdg_surface_id,
                        toplevel_id,
                        xdg.toplevel_id
                    );
                    return false;
                }
                Some(xdg) => xdg.wl_surface_id,
                None => {
                    crate::serial_println!(
                        "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=unknown_xdg_surface wl_surface_id=0 xdg_surface_id={} toplevel_id={}",
                        client.tag,
                        request_log_pid(client),
                        xdg_surface_id,
                        toplevel_id
                    );
                    return false;
                }
            };
            if client.objects.contains_key(&toplevel_id) {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=duplicate_new_id wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                    client.tag,
                    request_log_pid(client),
                    wl_surface_id,
                    xdg_surface_id,
                    toplevel_id,
                );
                return false;
            }
            if client.objects.get(&wl_surface_id) != Some(&ObjectRole::Surface)
                || !client.surfaces.contains_key(&wl_surface_id)
            {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=missing_wl_surface_state wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                    client.tag,
                    request_log_pid(client),
                    wl_surface_id,
                    xdg_surface_id,
                    toplevel_id,
                );
                return false;
            }
            let surface_ref = WaylandSurfaceRef::new(client.tag, wl_surface_id);
            if !client
                .display_session
                .xdg_surface_created(surface_ref.to_surface_id())
            {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=xdg_surface_fsm_missing wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                    client.tag,
                    request_log_pid(client),
                    wl_surface_id,
                    xdg_surface_id,
                    toplevel_id,
                );
                return false;
            }
            if let Err(err) =
                wayland_note_xdg_toplevel_role(&mut client.display_session, surface_ref)
            {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=get_toplevel outcome=rejected proof_source=structured proof_status=rejected reason=adapter_error err={:?} wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                    client.tag,
                    request_log_pid(client),
                    err,
                    wl_surface_id,
                    xdg_surface_id,
                    toplevel_id,
                );
                return false;
            }
            let Some(window) = allocate_window(client.tag, toplevel_id) else {
                return false;
            };
            client.note_xdg_get_toplevel_accepted(wl_surface_id, xdg_surface_id, toplevel_id);
            let first_get_toplevel = client
                .xdg_surfaces
                .get(&xdg_surface_id)
                .map(|xdg| xdg.toplevel_id == 0)
                .unwrap_or(true);
            client.objects.insert(toplevel_id, ObjectRole::XdgToplevel);
            client.inherit_resource_version(xdg_surface_id, toplevel_id);
            client.toplevels.insert(
                toplevel_id,
                ToplevelState {
                    window: Some(window),
                    configure_size: None,
                    wl_surface_id,
                    ..ToplevelState::default()
                },
            );
            if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
                xdg.toplevel_id = toplevel_id;
            }
            wayland_log!(
                "[WAYLAND] req get_toplevel tag={} pid={} wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={}",
                client.tag,
                request_log_pid(client),
                attempt_wm_base_id,
                wl_surface_id,
                xdg_surface_id,
                toplevel_id
            );
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=get_toplevel outcome=accepted proof_source=structured proof_status=accepted wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} accepted={}",
                client.tag,
                request_log_pid(client),
                client.tag,
                attempt_wm_base_id,
                wl_surface_id,
                xdg_surface_id,
                toplevel_id,
                client.xdg_get_toplevel_accepted_count
            );
            if first_get_toplevel {
                dispatch_phase_hook_first_get_toplevel(
                    client,
                    now_ms,
                    attempt_wm_base_id,
                    xdg_surface_id,
                    toplevel_id,
                    wl_surface_id,
                );
            }

            // Avoid the classic xdg-shell deadlock:
            // many clients wait for the initial configure before their first wl_surface.commit(),
            // so we must send configure immediately after the role is assigned.
            let need_initial = client
                .xdg_surfaces
                .get(&xdg_surface_id)
                .map(|xdg| !xdg.initial_configure_sent)
                .unwrap_or(false);
            if need_initial {
                let _ = queue_xdg_configure_pair(client, now_ms, xdg_surface_id, toplevel_id, true);
            }

            true
        }
        XDG_SURFACE_GET_POPUP => {
            if cfg!(feature = "mac-graphics-workload") {
                let popup_id = read_u32_at(body, 0).unwrap_or(0);
                if popup_id != 0 {
                    client.objects.insert(popup_id, ObjectRole::Popup);
                }
                return true;
            }
            create_popup(client, xdg_surface_id, body)
        }
        XDG_SURFACE_SET_WINDOW_GEOMETRY => {
            let Some(geometry) = read_rect(body) else {
                return false;
            };
            // The captured workload's window is its whole buffer.
            if geometry.w > 0
                && geometry.h > 0
                && !cfg!(feature = "mac-graphics-workload")
                && let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id)
            {
                xdg.pending_geometry = Some(geometry);
            }
            true
        }
        XDG_SURFACE_ACK_CONFIGURE => {
            let mut cur = ParseCursor::new(body);
            let serial = cur.read_u32().unwrap_or(0);
            let Some((wl_surface_id, configured_serial, acked_serial, invalid_ack_count)) =
                client.xdg_surfaces.get(&xdg_surface_id).map(|xdg| {
                    (
                        xdg.wl_surface_id,
                        xdg.configured_serial,
                        xdg.acked_serial,
                        xdg.invalid_ack_count,
                    )
                })
            else {
                dispatch_phase_hook_invalid_ack_configure(
                    client,
                    xdg_surface_id,
                    serial,
                    0,
                    0,
                    0,
                    "unknown_xdg_surface",
                );
                return false;
            };
            // A client may answer an older configure while a newer one is on
            // its way to it: that answer settles nothing and is no error.
            let first_serial = client
                .xdg_surfaces
                .get(&xdg_surface_id)
                .map_or(0, |xdg| xdg.first_serial);
            if !cfg!(feature = "mac-graphics-workload")
                && crate::ui::window::configure::ack_is_outdated(
                    serial,
                    first_serial,
                    configured_serial,
                )
            {
                return true;
            }
            if serial == 0 || configured_serial == 0 || serial != configured_serial {
                let reason = if serial == 0 {
                    "zero_serial"
                } else if configured_serial == 0 {
                    "no_configure"
                } else {
                    "mismatched_serial"
                };
                if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
                    xdg.last_seen_ack_serial = serial;
                    xdg.invalid_ack_count = xdg.invalid_ack_count.saturating_add(1);
                    xdg.configured = false;
                }
                record_ack_configure_request_chain_before_seen(
                    client,
                    wl_surface_id,
                    xdg_surface_id,
                    serial,
                );
                dispatch_phase_hook_invalid_ack_configure(
                    client,
                    xdg_surface_id,
                    serial,
                    configured_serial,
                    acked_serial,
                    invalid_ack_count.saturating_add(1),
                    reason,
                );
                return false;
            }
            let duplicate_ack = acked_serial == serial;
            if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
                xdg.last_seen_ack_serial = serial;
                xdg.acked_serial = serial;
                xdg.configured = true;
            }
            record_ack_configure_request_chain_before_seen(
                client,
                wl_surface_id,
                xdg_surface_id,
                serial,
            );
            if duplicate_ack {
                crate::serial_println!(
                    "[WAYLAND][XDGTRACE] tag={} pid={} kind=ack_configure outcome=duplicate proof_source=structured proof_status=duplicate xdg_surface_id={} serial={} configured_serial={}",
                    client.tag,
                    request_log_pid(client),
                    xdg_surface_id,
                    serial,
                    configured_serial
                );
                true
            } else {
                #[cfg(feature = "mac-graphics-workload")]
                crate::runtime::tasks::mac_graphics_gtk::observe_configure_cpu(
                    client.peer_pid,
                    client.tag,
                    xdg_surface_id,
                    serial,
                    true,
                );
                dispatch_phase_hook_matching_ack_configure(client, now_ms, xdg_surface_id, serial);
                true
            }
        }
        _ => true,
    }
}

fn handle_xdg_toplevel_request(
    client: &mut WaylandClient,
    toplevel_id: u32,
    opcode: u16,
    body: &[u8],
) -> bool {
    match opcode {
        XDG_TOPLEVEL_DESTROY => {
            remove_object(client, toplevel_id);
            true
        }
        XDG_TOPLEVEL_SET_TITLE => {
            let mut cur = ParseCursor::new(body);
            if let Some(title) = cur.read_string() {
                set_toplevel_window_title(client.tag, toplevel_id, title.as_str());
            }
            true
        }
        XDG_TOPLEVEL_SET_APP_ID => {
            let mut cur = ParseCursor::new(body);
            if let Some(app_id) = cur.read_string() {
                #[cfg(feature = "mac-graphics-workload")]
                crate::runtime::tasks::mac_graphics_gtk::observe_app_id(
                    client.peer_pid,
                    client.tag,
                    &app_id,
                );
                if !app_id.is_empty() {
                    client.set_app_id(app_id.as_str());
                }
            }
            true
        }
        _ if cfg!(feature = "mac-graphics-workload") => true,
        _ => handle_toplevel_window_request(client, toplevel_id, opcode, body),
    }
}

fn advertised_registry_globals() -> &'static [(u32, &'static str, u32)] {
    &[
        (WAYLAND_GLOBAL_COMPOSITOR, WAYLAND_IFACE_COMPOSITOR, 4),
        (WAYLAND_GLOBAL_SHM, WAYLAND_IFACE_SHM, 1),
        // GTK4 import-oci runs regressed to "surface=1, xdg bind never starts" after
        // re-advertising the legacy v6 shell. Keep the stable xdg-shell global only;
        // the v6 handler remains for older clients that explicitly bind it anyway.
        (WAYLAND_GLOBAL_XDG_WM_BASE, WAYLAND_IFACE_XDG_WM_BASE, 7),
        (WAYLAND_GLOBAL_SEAT, WAYLAND_IFACE_SEAT, WL_SEAT_VERSION),
        (WAYLAND_GLOBAL_OUTPUT, WAYLAND_IFACE_OUTPUT, 3),
        (WAYLAND_GLOBAL_SUBCOMPOSITOR, WAYLAND_IFACE_SUBCOMPOSITOR, 1),
        (
            WAYLAND_GLOBAL_DATA_DEVICE_MANAGER,
            WAYLAND_IFACE_DATA_DEVICE_MANAGER,
            3,
        ),
    ]
}

fn role_for_bind(name: u32, interface: &str) -> ObjectRole {
    match interface {
        WAYLAND_IFACE_COMPOSITOR => ObjectRole::Compositor,
        WAYLAND_IFACE_SHM => ObjectRole::Shm,
        WAYLAND_IFACE_XDG_WM_BASE => ObjectRole::XdgWmBase,
        WAYLAND_IFACE_ZXDG_SHELL_V6 => ObjectRole::XdgWmBase,
        WAYLAND_IFACE_SEAT => ObjectRole::Seat,
        WAYLAND_IFACE_OUTPUT => ObjectRole::Output,
        WAYLAND_IFACE_SUBCOMPOSITOR => ObjectRole::Subcompositor,
        WAYLAND_IFACE_SUBSURFACE => ObjectRole::Subsurface,
        WAYLAND_IFACE_DATA_DEVICE_MANAGER => ObjectRole::DataDeviceManager,
        WAYLAND_IFACE_DATA_SOURCE => ObjectRole::DataSource,
        WAYLAND_IFACE_DATA_DEVICE => ObjectRole::DataDevice,
        WAYLAND_IFACE_POINTER => ObjectRole::Pointer,
        WAYLAND_IFACE_KEYBOARD => ObjectRole::Keyboard,
        WAYLAND_IFACE_REGION => ObjectRole::Region,
        WAYLAND_IFACE_SURFACE => ObjectRole::Surface,
        WAYLAND_IFACE_SHM_POOL => ObjectRole::ShmPool,
        WAYLAND_IFACE_BUFFER => ObjectRole::Buffer,
        WAYLAND_IFACE_CALLBACK => ObjectRole::Callback,
        WAYLAND_IFACE_XDG_SURFACE => ObjectRole::XdgSurface,
        WAYLAND_IFACE_XDG_TOPLEVEL => ObjectRole::XdgToplevel,
        WAYLAND_IFACE_XDG_POSITIONER => ObjectRole::Positioner,
        WAYLAND_IFACE_XDG_POPUP => ObjectRole::Popup,
        WAYLAND_IFACE_VIEWPORTER => ObjectRole::Viewporter,
        WAYLAND_IFACE_FRACTIONAL_SCALE_MANAGER => ObjectRole::FractionalScaleManager,
        WAYLAND_IFACE_XDG_OUTPUT_MANAGER => ObjectRole::XdgOutputManager,
        WAYLAND_IFACE_TEXT_INPUT_MANAGER => ObjectRole::TextInputManager,
        _ => match name {
            WAYLAND_GLOBAL_COMPOSITOR => ObjectRole::Compositor,
            WAYLAND_GLOBAL_SHM => ObjectRole::Shm,
            WAYLAND_GLOBAL_XDG_WM_BASE => ObjectRole::XdgWmBase,
            WAYLAND_GLOBAL_ZXDG_SHELL_V6 => ObjectRole::XdgWmBase,
            WAYLAND_GLOBAL_SEAT => ObjectRole::Seat,
            WAYLAND_GLOBAL_OUTPUT => ObjectRole::Output,
            WAYLAND_GLOBAL_SUBCOMPOSITOR => ObjectRole::Subcompositor,
            WAYLAND_GLOBAL_DATA_DEVICE_MANAGER => ObjectRole::DataDeviceManager,
            _ => ObjectRole::Unknown,
        },
    }
}

fn queue_registry_globals(client: &mut WaylandClient, registry_id: u32, now_ms: u64) {
    for (name, interface, version) in advertised_registry_globals().iter().copied() {
        queue_registry_global(client, registry_id, name, interface, version, now_ms);
    }
    // A display with a scale also says how clients hear it and answer it.
    if !client.scale.is_one() && !cfg!(feature = "mac-graphics-workload") {
        for (name, interface, version) in SCALE_GLOBALS {
            queue_registry_global(client, registry_id, name, interface, version, now_ms);
        }
    }
    // The captured workload has an input program of its own.
    if !cfg!(feature = "mac-graphics-workload") {
        queue_registry_global(
            client,
            registry_id,
            WAYLAND_GLOBAL_TEXT_INPUT_MANAGER,
            WAYLAND_IFACE_TEXT_INPUT_MANAGER,
            1,
            now_ms,
        );
    }
}

fn queue_registry_global(
    client: &mut WaylandClient,
    registry_id: u32,
    name: u32,
    interface: &str,
    version: u32,
    now_ms: u64,
) {
    let mut payload = Vec::new();
    push_u32(&mut payload, name);
    push_string(&mut payload, interface);
    push_u32(&mut payload, version);
    let event_len = 8usize.saturating_add(payload.len());
    queue_event(
        client,
        registry_id,
        WL_REGISTRY_EVT_GLOBAL,
        payload.as_slice(),
    );
    let q_after = client.sendq.len();
    client.record_registry_global_advertised(name, interface, version, q_after);
    if interface == WAYLAND_IFACE_XDG_WM_BASE {
        let szop = ((event_len as u32) << 16) | (WL_REGISTRY_EVT_GLOBAL as u32);
        let mut header = [0u8; 8];
        header[..4].copy_from_slice(&registry_id.to_le_bytes());
        header[4..].copy_from_slice(&szop.to_le_bytes());
        let wire_start = q_after.saturating_sub(event_len);
        let wire = if q_after >= event_len {
            &client.sendq[wire_start..q_after]
        } else {
            &[][..]
        };
        let header_hex = wayland_wire_hex(header.as_slice(), 8);
        let payload_hex = wayland_wire_hex(payload.as_slice(), 64);
        let wire_hex = wayland_wire_hex(wire, 64);
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=global_raw_wire registry={} object_id={} opcode={} size={} szop=0x{:08x} name={} iface={} iface_len={} ver={} header_len={} header_hex={} payload_len={} payload_hex={} wire_len={} wire_hex={} payload_truncated={} wire_truncated={}",
            client.tag,
            request_log_pid(client),
            registry_id,
            registry_id,
            WL_REGISTRY_EVT_GLOBAL,
            event_len,
            szop,
            name,
            interface,
            interface.len(),
            version,
            header.len(),
            header_hex.as_str(),
            payload.len(),
            payload_hex.as_str(),
            wire.len(),
            wire_hex.as_str(),
            (payload.len() > 64) as u8,
            (wire.len() > 64) as u8
        );
    }
    let pending =
        if interface == WAYLAND_IFACE_XDG_WM_BASE || interface == WAYLAND_IFACE_ZXDG_SHELL_V6 {
            Some(client.note_xdg_global_queued(now_ms, q_after))
        } else {
            None
        };
    if let Some(pending) = pending {
        if interface == WAYLAND_IFACE_XDG_WM_BASE {
            crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
                event: abi::klog2::KlogEventId::XdgGlobalQueued,
                session_id: wayland_ladder_session_id(client),
                client_id: client.tag,
                surface_id: 0,
                object_id: name,
                serial: 0,
                level: WaylandLadderLevel::L6.code(),
                flags: 0,
            });
        }
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=global_queued registry={} name={} iface={} ver={} bytes={} q_after={} pending_bytes={} queued_count={}",
            client.tag,
            request_log_pid(client),
            registry_id,
            name,
            interface,
            version,
            event_len,
            q_after,
            pending,
            client.xdg_global_queued_count
        );
    }
    let advertised_role = role_for_bind(name, interface);
    crate::serial_println!(
        "[WAYLAND][GLOBAL] tag={} pid={} kind=global_advertised registry={} object={} name={} iface={} ver={} payload_len={} event_len={} q_after={}",
        client.tag,
        request_log_pid(client),
        registry_id,
        object_role_label(advertised_role),
        name,
        interface,
        version,
        payload.len(),
        event_len,
        q_after
    );
    wayland_ladder_log_global_advertised(client, registry_id, name, interface, version);
}

fn queue_shm_formats(client: &mut WaylandClient, shm_obj_id: u32) {
    let mut payload0 = Vec::new();
    push_u32(&mut payload0, WL_SHM_FORMAT_ARGB8888);
    queue_event(client, shm_obj_id, WL_SHM_EVT_FORMAT, payload0.as_slice());
    let mut payload1 = Vec::new();
    push_u32(&mut payload1, WL_SHM_FORMAT_XRGB8888);
    queue_event(client, shm_obj_id, WL_SHM_EVT_FORMAT, payload1.as_slice());
}

fn queue_seat_state(client: &mut WaylandClient, seat_id: u32) {
    let mut payload = Vec::new();
    push_u32(&mut payload, wl_seat_capabilities());
    queue_event(
        client,
        seat_id,
        WL_SEAT_EVT_CAPABILITIES,
        payload.as_slice(),
    );
}

include!("output_events.rs");

fn queue_output_state(client: &mut WaylandClient, output_id: u32, version: u32) {
    let pixels = crate::drivers::framebuffer::fb_size()
        .and_then(|(w, h)| Some([i32::try_from(w).ok()?, i32::try_from(h).ok()?]))
        .filter(|size| size[0] > 0 && size[1] > 0)
        .unwrap_or([WAYLAND_OUTPUT_W, WAYLAND_OUTPUT_H]);
    // The same pixel pitch at every size (340 mm for 1280 pixels), so a larger
    // display is a larger surface to clients and not a denser one.
    let millimetres = [
        pixels[0].saturating_mul(340) / WAYLAND_OUTPUT_W,
        pixels[1].saturating_mul(190) / WAYLAND_OUTPUT_H,
    ];
    // A client that does not follow the display's scale draws at the next
    // whole one; one that does hears the real scale for each surface.
    let scale = client.scale.wayland_output_scale();
    for (opcode, body) in
        output_events(pixels, millimetres, WAYLAND_OUTPUT_REFRESH_MHZ, version, scale)
    {
        queue_event(client, output_id, opcode, &body);
    }
}

fn queue_xdg_toplevel_configure(client: &mut WaylandClient, toplevel_id: u32) {
    if toplevel_id == 0 {
        return;
    }
    let Some(top) = client.toplevels.get_mut(&toplevel_id) else {
        return;
    };
    top.configured = true;
    #[cfg(not(feature = "mac-graphics-workload"))]
    {
        let first = !top.told_bounds;
        top.told_bounds = true;
        let size = top.configure_size;
        let surface = top.wl_surface_id;
        let size = size.map(|size| surface_units(client, surface).configure(size));
        if first {
            queue_toplevel_bounds(client, toplevel_id);
        }
        let states = toplevel_states(client, toplevel_id);
        if let Some(top) = client.toplevels.get_mut(&toplevel_id) {
            top.sent_states = states;
            top.answer = false;
        }
        let payload = states.payload(size);
        queue_event(
            client,
            toplevel_id,
            XDG_TOPLEVEL_EVT_CONFIGURE,
            payload.as_slice(),
        );
    }
    #[cfg(feature = "mac-graphics-workload")]
    {
    let size = top.configure_size.unwrap_or_else(|| {
        crate::ui::window::configure::ConfigureSize::new(WAYLAND_WINDOW_W, WAYLAND_WINDOW_H)
            .expect("positive default window size")
    });
    let payload = size.payload();
    queue_event(
        client,
        toplevel_id,
        XDG_TOPLEVEL_EVT_CONFIGURE,
        payload.as_slice(),
    );
    }
}

fn queue_xdg_configure_pair(
    client: &mut WaylandClient,
    now_ms: u64,
    xdg_surface_id: u32,
    toplevel_id: u32,
    mark_initial: bool,
) -> Option<u32> {
    if xdg_surface_id == 0 || !client.xdg_surfaces.contains_key(&xdg_surface_id) {
        return None;
    }
    let serial = client.next_serial();
    if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
        if mark_initial {
            xdg.initial_configure_sent = true;
        }
        if xdg.first_serial == 0 {
            xdg.first_serial = serial;
        }
        xdg.configured_serial = serial;
        xdg.acked_serial = 0;
        xdg.configured = false;
        xdg.commit_after_ack_seen = false;
        xdg.mapped_ready = false;
    }
    if toplevel_id != 0 {
        queue_xdg_toplevel_configure(client, toplevel_id);
    } else if let Some(popup_id) = client
        .xdg_surfaces
        .get(&xdg_surface_id)
        .map(|xdg| xdg.popup_id)
        .filter(|popup_id| *popup_id != 0)
    {
        queue_xdg_popup_configure(client, popup_id);
    }
    queue_xdg_surface_configure(client, xdg_surface_id, serial, now_ms);
    let (pending, should_log) =
        client.note_xdg_configure_queued(serial, xdg_surface_id, toplevel_id, client.sendq.len());
    if should_log {
        crate::serial_println!(
            "[WAYLAND][XDG_CONFIGURE_WIRE] tag={} pid={} phase=queued serial={} xdg_surface_id={} toplevel_id={} q_after={} pending_bytes={} queued_count={}",
            client.tag,
            request_log_pid(client),
            serial,
            xdg_surface_id,
            toplevel_id,
            client.sendq.len(),
            pending,
            client.xdg_configure_queued_count
        );
    }
    Some(serial)
}

fn queue_xdg_surface_configure(
    client: &mut WaylandClient,
    xdg_surface_id: u32,
    serial: u32,
    now_ms: u64,
) {
    if xdg_surface_id == 0 || serial == 0 {
        return;
    }
    dispatch_phase_hook_configure_queued(client, now_ms, xdg_surface_id, serial);
    let mut payload = Vec::new();
    push_u32(&mut payload, serial);
    queue_event(
        client,
        xdg_surface_id,
        XDG_SURFACE_EVT_CONFIGURE,
        payload.as_slice(),
    );
}

// Dispatch hooks that bridge request/transition events to phase telemetry.
#[inline]
fn dispatch_phase_hook_first_create_surface(
    client: &mut WaylandClient,
    now_ms: u64,
    surface_id: u32,
) {
    client.record_phase_surface_ms(now_ms);
    let _ = wayland_note_wl_surface_created(
        &mut client.display_session,
        WaylandSurfaceRef::new(client.tag, surface_id),
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::WlSurfaceCreated,
        surface_id,
        surface_id,
        0,
    );
    wayland_ladder_log_surface_created(client, surface_id);
}

#[inline]
fn dispatch_phase_hook_first_surface_attach(
    client: &mut WaylandClient,
    now_ms: u64,
    surface_id: u32,
    buffer_id: u32,
) {
    let _ = (surface_id, buffer_id);
    client.record_phase_attach_ms(now_ms);
}

#[inline]
fn dispatch_phase_hook_first_get_xdg_surface(
    client: &mut WaylandClient,
    now_ms: u64,
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
) {
    client.record_phase_xdg_surface_ms(now_ms);
    wayland_ladder_log_xdg_surface_created(client, wm_base_id, wl_surface_id, xdg_surface_id);
}

#[inline]
fn dispatch_phase_hook_first_get_toplevel(
    client: &mut WaylandClient,
    now_ms: u64,
    wm_base_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    wl_surface_id: u32,
) {
    client.record_phase_toplevel_ms(now_ms);
    wayland_ladder_log_xdg_toplevel_created(
        client,
        wm_base_id,
        xdg_surface_id,
        toplevel_id,
        wl_surface_id,
    );
}

#[inline]
fn dispatch_phase_hook_configure_queued(
    client: &mut WaylandClient,
    now_ms: u64,
    xdg_surface_id: u32,
    serial: u32,
) {
    client.record_phase_configure_ms(now_ms);
    let xdg_ids = if let Some(xdg) = client.xdg_surfaces.get_mut(&xdg_surface_id) {
        if xdg.configured_serial == serial {
            xdg.acked_serial = 0;
        }
        Some((xdg.wm_base_id, xdg.wl_surface_id, xdg.toplevel_id))
    } else {
        None
    };
    if let Some((wm_base_id, wl_surface_id, toplevel_id)) = xdg_ids {
        if let Err(err) = wayland_note_xdg_configure(
            &mut client.display_session,
            WaylandSurfaceRef::new(client.tag, wl_surface_id),
            serial,
        ) {
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} kind=configure outcome=rejected proof_source=structured proof_status=rejected reason=adapter_error err={:?} xdg_surface_id={} wl_surface_id={} serial={}",
                client.tag,
                request_log_pid(client),
                err,
                xdg_surface_id,
                wl_surface_id,
                serial
            );
            return;
        }
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=configure_sent outcome=accepted proof_source=structured proof_status=accepted wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} serial={}",
            client.tag,
            request_log_pid(client),
            client.tag,
            wm_base_id,
            wl_surface_id,
            xdg_surface_id,
            toplevel_id,
            serial,
            serial
        );
        client.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::ConfigureSent,
            wl_surface_id,
            xdg_surface_id,
            serial,
        );
        wayland_ladder_log_configure_sent(
            client,
            wm_base_id,
            wl_surface_id,
            xdg_surface_id,
            toplevel_id,
            serial,
        );
    } else {
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=configure outcome=rejected proof_source=structured proof_status=rejected reason=unknown_xdg_surface xdg_surface_id={} wl_surface_id=0 serial={}",
            client.tag,
            request_log_pid(client),
            xdg_surface_id,
            serial
        );
    }
}

#[inline]
fn dispatch_phase_hook_matching_ack_configure(
    client: &mut WaylandClient,
    now_ms: u64,
    xdg_surface_id: u32,
    serial: u32,
) {
    client.record_phase_ack_ms(now_ms);
    if let Some((wm_base_id, wl_surface_id, toplevel_id, configured_serial)) =
        client.xdg_surfaces.get(&xdg_surface_id).map(|xdg| {
            (
                xdg.wm_base_id,
                xdg.wl_surface_id,
                xdg.toplevel_id,
                xdg.configured_serial,
            )
        })
    {
        if let Err(err) = wayland_note_xdg_ack_configure(
            &mut client.display_session,
            WaylandSurfaceRef::new(client.tag, wl_surface_id),
            serial,
        ) {
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} kind=ack_configure outcome=rejected proof_source=structured proof_status=rejected reason=adapter_error err={:?} xdg_surface_id={} wl_surface_id={} serial={}",
                client.tag,
                request_log_pid(client),
                err,
                xdg_surface_id,
                wl_surface_id,
                serial
            );
            return;
        }
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=ack_configure outcome=accepted proof_source=structured proof_status=accepted wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} serial={}",
            client.tag,
            request_log_pid(client),
            client.tag,
            wm_base_id,
            wl_surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            serial,
            serial
        );
        client.record_runtime_presentable_surface_event(
            RuntimePresentableSurfaceEventKind::AckConfigureSeen,
            wl_surface_id,
            xdg_surface_id,
            serial,
        );
        wayland_ladder_log_ack_configure_seen(
            client,
            wm_base_id,
            wl_surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            serial,
        );
    } else {
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} kind=ack_configure outcome=rejected proof_source=structured proof_status=rejected reason=unknown_xdg_surface xdg_surface_id={} wl_surface_id=0 serial={}",
            client.tag,
            request_log_pid(client),
            xdg_surface_id,
            serial
        );
    }
}

#[inline]
fn record_ack_configure_request_chain_before_seen(
    client: &mut WaylandClient,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    serial: u32,
) {
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::ConfigureReadObserved,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::ConfigureDispatchObserved,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::AckConfigureIntentObserved,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::AckConfigureOutboundQueued,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::AckConfigureFlushIntent,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::KernelWriteAckConfigure,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
    client.record_runtime_presentable_surface_event(
        RuntimePresentableSurfaceEventKind::ServerDecodedAckConfigure,
        wl_surface_id,
        xdg_surface_id,
        serial,
    );
}

#[inline]
fn dispatch_phase_hook_invalid_ack_configure(
    client: &WaylandClient,
    xdg_surface_id: u32,
    serial: u32,
    configured_serial: u32,
    acked_serial: u32,
    invalid_ack_count: u32,
    reason: &str,
) {
    crate::serial_println!(
        "[WAYLAND][XDGTRACE] tag={} pid={} kind=ack_configure outcome=invalid xdg_surface_id={} serial={} configured_serial={} proof_acked_serial={} invalid_ack_count={} reason={}",
        client.tag,
        request_log_pid(client),
        xdg_surface_id,
        serial,
        configured_serial,
        acked_serial,
        invalid_ack_count,
        reason
    );
}

#[inline]
fn dispatch_phase_hook_first_surface_commit(
    client: &mut WaylandClient,
    now_ms: u64,
    surface_id: u32,
) {
    let _ = surface_id;
    client.record_phase_commit_ms(now_ms);
}

#[inline]
fn dispatch_phase_hook_map_ready_transition(
    client: &mut WaylandClient,
    now_ms: u64,
    surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
) {
    client.record_phase_map_ms(now_ms);
    let sequence = client.commit_total;
    let (wm_base_id, configured_serial, acked_serial) = client
        .xdg_surfaces
        .get(&xdg_surface_id)
        .map(|xdg| (xdg.wm_base_id, xdg.configured_serial, xdg.acked_serial))
        .unwrap_or((0, 0, 0));
    let projection = match wayland_note_wl_surface_commit(
        &mut client.display_session,
        WaylandSurfaceRef::new(client.tag, surface_id),
        sequence,
        true,
    ) {
        Ok(projection) => projection,
        Err(err) => {
            crate::serial_println!(
                "[WAYLAND][XDGTRACE] tag={} pid={} kind=surface_commit outcome=rejected proof_source=structured proof_status=rejected reason=adapter_error err={:?} surface_id={} xdg_surface_id={} toplevel_id={} commit_sequence={}",
                client.tag,
                request_log_pid(client),
                err,
                surface_id,
                xdg_surface_id,
                toplevel_id,
                sequence
            );
            return;
        }
    };
    if projection.window_ready {
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=surface_commit outcome=accepted proof_source=structured proof_status=accepted wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} commit_sequence={} surface_concrete=1 toplevel_concrete=1 presentable=1 window_ready=1",
            client.tag,
            request_log_pid(client),
            client.tag,
            wm_base_id,
            surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            sequence
        );
        let ladder_lifecycle = WaylandLadderLifecycleLog {
            client,
            wm_base_id,
            wl_surface_id: surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            commit_sequence: sequence,
        };
        wayland_ladder_log_commit_after_configure(ladder_lifecycle);
        let proof_count = client.note_window_ready_proof(WaylandWindowReadyProof {
            wm_base_id,
            wl_surface_id: surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            commit_sequence: sequence,
        });
        crate::serial_println!(
            "[WAYLAND][B7PROOF] proof_source=structured proof_status=accepted proof_class=wayland_lifecycle_window_ready window_ready_proof=1 proof_count={} pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} commit_sequence={} surface_concrete=1 toplevel_concrete=1 presentable=1 window_ready=1",
            proof_count,
            request_log_pid(client),
            client.tag,
            client.tag,
            wm_base_id,
            surface_id,
            surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            sequence
        );
        let ladder_lifecycle = WaylandLadderLifecycleLog {
            client,
            wm_base_id,
            wl_surface_id: surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            commit_sequence: sequence,
        };
        wayland_ladder_log_window_ready_candidate(ladder_lifecycle);
    } else {
        let surface_concrete = if projection.surface_ready { 1 } else { 0 };
        let toplevel_concrete = if projection.xdg_toplevel_role { 1 } else { 0 };
        let presentable = if projection.surface_ready
            && projection.xdg_surface_created
            && projection.xdg_toplevel_role
            && configured_serial != 0
            && acked_serial != 0
            && acked_serial == configured_serial
        {
            1
        } else {
            0
        };
        crate::serial_println!(
            "[WAYLAND][XDGTRACE] tag={} pid={} client_tag={} kind=surface_commit outcome=observed proof_source=structured proof_status=observed reject_reason=projection_not_window_ready wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} commit_sequence={} surface_concrete={} toplevel_concrete={} presentable={} window_ready=0",
            client.tag,
            request_log_pid(client),
            client.tag,
            wm_base_id,
            surface_id,
            xdg_surface_id,
            toplevel_id,
            configured_serial,
            acked_serial,
            sequence,
            surface_concrete,
            toplevel_concrete,
            presentable
        );
    }
}

fn queue_xdg_wm_base_ping(client: &mut WaylandClient, wm_base_id: u32, serial: u32) -> bool {
    if wm_base_id == 0 || serial == 0 {
        return false;
    }
    let mut payload = Vec::new();
    push_u32(&mut payload, serial);
    queue_event(client, wm_base_id, XDG_WM_BASE_EVT_PING, payload.as_slice());
    true
}

fn queue_delete_id(client: &mut WaylandClient, display_obj: u32, object_id: u32) {
    let mut payload = Vec::new();
    push_u32(&mut payload, object_id);
    queue_event(
        client,
        display_obj,
        WL_DISPLAY_EVT_DELETE_ID,
        payload.as_slice(),
    );
}

fn queue_event(client: &mut WaylandClient, object_id: u32, opcode: u16, payload: &[u8]) {
    let size = 8usize.saturating_add(payload.len());
    if size > u16::MAX as usize {
        return;
    }
    if client.evt_log_budget > 0 {
        client.evt_log_budget = client.evt_log_budget.saturating_sub(1);
        let role = client
            .objects
            .get(&object_id)
            .copied()
            .unwrap_or(ObjectRole::Unknown);
        crate::serial_println!(
            "[WAYLAND][EVT] tag={} pid={} obj={} role={} op={} payload_len={} q_before={}",
            client.tag,
            client.pid_hint,
            object_id,
            object_role_label(role),
            opcode,
            payload.len(),
            client.sendq.len()
        );
    }
    push_u32(&mut client.sendq, object_id);
    let szop = ((size as u32) << 16) | (opcode as u32);
    push_u32(&mut client.sendq, szop);
    client.sendq.extend_from_slice(payload);
}

type ToplevelTitleKey = (u32, u32);

static TOPLEVEL_WINDOW_TITLES: Mutex<Option<BTreeMap<ToplevelTitleKey, &'static str>>> =
    Mutex::new(None);

fn with_toplevel_window_titles<R>(
    f: impl FnOnce(&mut BTreeMap<ToplevelTitleKey, &'static str>) -> R,
) -> R {
    let mut guard = TOPLEVEL_WINDOW_TITLES.lock();
    let titles = guard.get_or_insert_with(BTreeMap::new);
    f(titles)
}

fn set_toplevel_window_title(client_tag: u32, toplevel_id: u32, title: &str) {
    if toplevel_id == 0 {
        return;
    }
    with_toplevel_window_titles(|titles| {
        let key = (client_tag, toplevel_id);
        let trimmed = title.trim();
        if trimmed.is_empty() {
            titles.remove(&key);
        } else {
            let leaked = alloc::boxed::Box::leak(String::from(trimmed).into_boxed_str());
            titles.insert(key, leaked);
        }
    });
}

fn clear_toplevel_window_title(client_tag: u32, toplevel_id: u32) {
    if toplevel_id == 0 {
        return;
    }
    with_toplevel_window_titles(|titles| {
        titles.remove(&(client_tag, toplevel_id));
    });
}

fn effective_toplevel_window_title(client_tag: u32, toplevel_id: u32) -> &'static str {
    with_toplevel_window_titles(|titles| {
        titles
            .get(&(client_tag, toplevel_id))
            .copied()
            .unwrap_or(WAYLAND_TITLE)
    })
}

fn wl_seat_capabilities() -> u32 {
    WL_SEAT_CAP_POINTER | WL_SEAT_CAP_KEYBOARD
}

fn remove_object(client: &mut WaylandClient, object_id: u32) {
    client.resource_versions.remove(&object_id);
    client.pointer_focus.remove(&object_id);
    client.cursor_roles.remove(&object_id);

    if client.cursor_request.is_some_and(|r|r.surface==object_id || r.pointer==object_id) {
        client.cursor_request=None;
        crate::drivers::virtio_gpu::restore_cursor(client.tag);
        crate::drivers::framebuffer::cursor_set_client(None);
    }
    #[cfg(feature = "mac-graphics-workload")]
    if client
        .mac_seat
        .focus
        .is_some_and(|focus| focus.surface_id == object_id)
        || client
            .mac_seat
            .keyboard
            .is_some_and(|r| r.object == object_id)
        || client
            .mac_seat
            .pointer
            .is_some_and(|r| r.object == object_id)
    {
        client
            .mac_seat
            .outbox
            .invalidate(seat_input::Error::Retired);
    }
    let role = client.objects.remove(&object_id);
    match role {
        Some(ObjectRole::Subsurface) => {
            if let Some(child) = client.subsurface_roles.surface(object_id) {
                let root = client.subsurface_roles.root(child);
                client.subsurface_roles.detach(child);
                if root != 0 { show_surface_buffer(client, root, None); }
            }
        }
        Some(ObjectRole::Surface) => {
            let root = client.subsurface_roles.root(object_id);
            client.subsurface_roles.destroy_surface(object_id);
            if root != 0 && root != object_id { show_surface_buffer(client, root, None); }
            if let Some(surface) = client.surfaces.remove(&object_id) {
                // Clear the renderer's client-buffer reference before the last
                // surface reference can retire/unmap a shm pool.
                if surface.xdg_surface_id != 0 {
                    remove_object(client, surface.xdg_surface_id);
                }
                if surface.has_frame_callback {
                    remove_object(client, surface.frame_callback);
                }
                let current = surface_current_buffer_id(&surface);
                let pending = surface_pending_buffer_id(&surface);
                if let Some(buffer_id) = current {
                    release_current_buffer(client, buffer_id);
                }
                if let Some(buffer_id) = pending {
                    if Some(buffer_id) != current {
                        maybe_finalize_buffer(client, buffer_id);
                    }
                }
            }
            client.composed_frames.remove(&object_id);
        }
        Some(ObjectRole::XdgSurface) => {
            if let Some(xdg) = client.xdg_surfaces.remove(&object_id) {
                if xdg.toplevel_id != 0 {
                    remove_object(client, xdg.toplevel_id);
                }
                if xdg.popup_id != 0 {
                    remove_object(client, xdg.popup_id);
                }
                if let Some(surface) = client.surfaces.get_mut(&xdg.wl_surface_id) {
                    surface.xdg_surface_id = 0;
                }
            }
        }
        Some(ObjectRole::XdgToplevel) => {
            if let Some(top) = client.toplevels.remove(&object_id) {
                retire_toplevel_window(client.tag, object_id, top.window);
            }
        }
        Some(ObjectRole::Popup) => {
            if let Some(popup) = client.popups.remove(&object_id) {
                retire_toplevel_window(client.tag, object_id, popup.window);
                for xdg in client.xdg_surfaces.values_mut() {
                    if xdg.popup_id == object_id {
                        xdg.popup_id = 0;
                    }
                }
            }
        }
        Some(ObjectRole::Region) => {
            client.regions.remove(&object_id);
        }
        Some(ObjectRole::Positioner) => {
            client.positioners.remove(&object_id);
        }
        Some(ObjectRole::Viewport | ObjectRole::FractionalScale | ObjectRole::XdgOutput) => {
            client.scale_objects.remove(&object_id);
        }
        Some(ObjectRole::TextInput) => {
            client.text_inputs.remove(&object_id);
        }
        Some(ObjectRole::ShmPool) => {
            if let Some(pool) = client.shm_pools.get_mut(&object_id) {
                pool.destroyed = true;
            }
            maybe_cleanup_shm_pool(client, object_id);
        }
        Some(ObjectRole::Buffer) => {
            if let Some(buf) = client.buffers.get_mut(&object_id) {
                buf.destroyed = true;
            }
            maybe_finalize_buffer(client, object_id);
        }
        _ => {}
    }
}

// One server-wide namespace, including unmapped toplevels and popups. The
// renderer has sixteen window slots; reserve at most that many Wayland
// identities at once.
static WAYLAND_WINDOW_SLOTS: Mutex<crate::ui::window::ownership::WindowSlots<16>> = Mutex::new(
    crate::ui::window::ownership::WindowSlots::new(WAYLAND_WINDOW_BASE),
);

fn allocate_window(client: u32, object: u32) -> Option<crate::ui::window::ownership::WindowLease> {
    WAYLAND_WINDOW_SLOTS.lock().reserve(client, object, |id| {
        crate::ui::compositor::wayland_window_id_available(id)
    })
}

fn retire_toplevel_window(
    client: u32,
    object: u32,
    window: Option<crate::ui::window::ownership::WindowLease>,
) {
    #[cfg(feature = "mac-graphics-workload")]
    crate::runtime::tasks::mac_graphics_gtk::note_surface_gone(client, object);
    let retired = window.is_none_or(|lease| {
        WAYLAND_WINDOW_SLOTS
            .lock()
            .retire(client, object, lease, |lease| {
                crate::ui::compositor::retire_wayland_window(lease)
            })
    });
    if retired {
        clear_toplevel_window_title(client, object);
    }
}

/// New toplevels open centered over the Dawn shell and cascade from there,
/// wrapping after a few steps so they never walk off-screen.
fn wayland_window_origin(slot: i32) -> (i32, i32) {
    const CASCADE_STEPS: i32 = 6;
    let step = slot.rem_euclid(CASCADE_STEPS) * WAYLAND_WINDOW_CASCADE_PX;
    match crate::drivers::framebuffer::fb_size() {
        Some((fbw, fbh)) => {
            let x0 = ((fbw as i32 - WAYLAND_WINDOW_W) / 2).max(0);
            let y0 = ((fbh as i32 - WAYLAND_WINDOW_H) / 2 - WAYLAND_WINDOW_CASCADE_PX * 2).max(0);
            (x0 + step, y0 + step)
        }
        None => (
            WAYLAND_WINDOW_ORIGIN_X + step,
            WAYLAND_WINDOW_ORIGIN_Y + step,
        ),
    }
}

fn ensure_toplevel_window(
    client: &mut WaylandClient,
    toplevel_id: u32,
    mapped: bool,
    opening: Option<Rect>,
) -> bool {
    let panel = crate::ui::window::panel_dock::is_panel_app_id(client.app_id_label());
    if panel && let Some(window) = client.toplevels.get(&toplevel_id).map(|t| t.window_id()) {
        // Known to the dock before it shows, so it does not arrive as a
        // new window (`panel_dock::quiet_window`).
        crate::ui::window::panel_dock::shown(client.app_id_label(), window);
    }
    let Some(top) = client.toplevels.get_mut(&toplevel_id) else {
        return false;
    };
    let Some(window) = top.window else {
        return false;
    };
    if !window.belongs_to(client.tag, toplevel_id) {
        return false;
    }
    if !mapped {
        if top.visible {
            let _ = crate::ui::compositor::set_window_visible(top.window_id(), false);
            crate::ui::compositor::clear_external_surface(top.window_id());
            top.visible = false;
        }
        return true;
    }
    // Placement and default size apply only when the window is first created;
    // afterwards the committed buffer owns the size (see
    // `show_surface_buffer`), so keep whatever rect is current.
    let backing = crate::ui::compositor::wayland_window_backing_rect(window);
    let rect = opening.or(backing).unwrap_or_else(|| {
        let slot = (top.window_id().saturating_sub(WAYLAND_WINDOW_BASE)) as i32;
        let (x, y) = wayland_window_origin(slot);
        Rect {
            x,
            y,
            w: WAYLAND_WINDOW_W,
            h: WAYLAND_WINDOW_H,
        }
    });
    let title = effective_toplevel_window_title(client.tag, toplevel_id);
    if !crate::ui::compositor::ensure_wayland_window(window, rect, title) {
        return false;
    }
    let newly_mapped = !top.visible;
    // A window its client minimized stays hidden while the client goes on
    // drawing it; only opening shows it.
    if newly_mapped || cfg!(feature = "mac-graphics-workload") {
        let _ = crate::ui::compositor::set_window_visible(top.window_id(), true);
    }
    top.visible = true;
    // A panel stands in the side column and leaves the keyboard where it is;
    // a new window lies above the workspace already.
    if newly_mapped && !panel {
        // A freshly mapped toplevel must not open behind the full-bleed Dawn
        // workspace; raise it and hand it focus like any desktop would.
        crate::ui::compositor::bring_to_front(top.window_id());
    }
    true
}

fn collect_runtime_candidates() -> (
    Vec<RuntimeCandidate>,
    Vec<RuntimeThreadCandidate>,
    RuntimeCandidateCollectStats,
) {
    let mut stats = RuntimeCandidateCollectStats::default();
    let procfs_hotpath_enabled = wayland_service_procfs_hotpath_enabled();
    if !procfs_hotpath_enabled {
        log_wayland_service_procfs_hotpath_skip("mounted_logfs_runtime_census_procfs_bypassed");
    }
    let mut header = abi::proc::ProcStatsSnapshotV1::default();
    let mut entries = [abi::proc::ProcStatEntryV1::default(); 256];
    let used = match libos_common::query_proc_stats(&mut header, &mut entries) {
        Ok(count) => min(count, entries.len()),
        Err(_) => {
            stats.stats_fetch_fail_count = stats.stats_fetch_fail_count.saturating_add(1);
            0
        }
    };
    let mut out = Vec::new();
    let mut thread_out = Vec::new();
    for entry in entries.iter().take(used) {
        let pid = entry.pid;
        if pid == 0
            || pid == spawn_policy::ORCHESTRATOROS_PID
            || pid == spawn_policy::DISPLAYOS_PID
            || pid == spawn_policy::STORAGEOS_PID
            || pid == spawn_policy::NETWORKOS_PID
            || pid == spawn_policy::DIAGNOSTICSOS_PID
        {
            stats.excluded_reserved_count = stats.excluded_reserved_count.saturating_add(1);
            continue;
        }
        let resolved_tgid = libos_common::process_identity::tgid_from_proc_stat_entry(*entry);
        if !push_runtime_candidate_from_tgid(
            pid,
            entry.state,
            entry.last_run_tick,
            resolved_tgid,
            &mut out,
            &mut thread_out,
            &mut stats,
        ) {
            continue;
        }
    }
    out.sort_by_key(|entry| core::cmp::Reverse(entry.last_run_tick));
    thread_out.sort_by_key(|entry| core::cmp::Reverse(entry.last_run_tick));
    (out, thread_out, stats)
}

fn push_runtime_candidate_from_tgid(
    pid: u32,
    state: ProcStateV1,
    last_run_tick: u64,
    resolved_tgid: Option<u32>,
    out: &mut Vec<RuntimeCandidate>,
    thread_out: &mut Vec<RuntimeThreadCandidate>,
    stats: &mut RuntimeCandidateCollectStats,
) -> bool {
    let Some(tgid) = resolved_tgid else {
        stats.excluded_non_tgid_count = stats.excluded_non_tgid_count.saturating_add(1);
        return false;
    };
    if tgid == 0 {
        stats.excluded_non_tgid_count = stats.excluded_non_tgid_count.saturating_add(1);
        return false;
    }
    if tgid != pid {
        stats.excluded_non_tgid_count = stats.excluded_non_tgid_count.saturating_add(1);
        thread_out.push(RuntimeThreadCandidate {
            pid,
            tgid,
            state,
            last_run_tick,
        });
        return false;
    }
    out.push(RuntimeCandidate {
        pid,
        state,
        last_run_tick,
    });
    true
}

fn proc_state_label(state: ProcStateV1) -> &'static str {
    match state {
        ProcStateV1::Running => "running",
        ProcStateV1::Runnable => "runnable",
        ProcStateV1::Dormant => "dormant",
        ProcStateV1::Unknown => "unknown",
    }
}

fn proc_environ_app_id(pid: u32, max_bytes: usize) -> String {
    let _ = (pid, max_bytes);
    String::new()
}

fn proc_environ_app_id_direct(pid: u32, max_bytes: usize) -> String {
    let _ = (pid, max_bytes);
    String::new()
}

fn push_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn wayland_wire_hex_nibble(value: u8) -> char {
    match value {
        0..=9 => (b'0' + value) as char,
        10..=15 => (b'a' + (value - 10)) as char,
        _ => unreachable!("hex nibble"),
    }
}

fn wayland_wire_hex(bytes: &[u8], max_bytes: usize) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    let limit = bytes.len().min(max_bytes);
    for byte in bytes.iter().take(limit).copied() {
        out.push(wayland_wire_hex_nibble((byte >> 4) & 0x0f));
        out.push(wayland_wire_hex_nibble(byte & 0x0f));
    }
    out
}

fn wayland_callback_data(now_ms: u64) -> u32 {
    (now_ms & (u32::MAX as u64)) as u32
}

fn push_string(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    let len = bytes.len().saturating_add(1);
    push_u32(out, len as u32);
    out.extend_from_slice(bytes);
    out.push(0);
    let pad = align4(len).saturating_sub(len);
    for _ in 0..pad {
        out.push(0);
    }
}

include!("wire_cursor.rs");

fn align_up_usize(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

/// What the client owning compositor window `window_id` calls its program
/// (`xdg_toplevel.set_app_id`). `None` when no live toplevel maps to the
/// window, empty while the client has not said it, and `None` too while the
/// server is at work: a window that arrives is asked about from within it.
pub(crate) fn wayland_window_app_id(window_id: u16) -> Option<alloc::string::String> {
    if window_id < WAYLAND_WINDOW_BASE {
        return None;
    }
    let guard = WAYLAND_RUNTIME.try_lock()?;
    let clients = &guard.as_ref()?.clients;
    clients
        .iter()
        .find(|client| {
            client
                .toplevels
                .iter()
                .any(|(_, top)| top.window_id() == window_id)
        })
        .map(|client| alloc::string::String::from(client.app_id_label()))
}

/// Asks the client owning compositor window `window_id` to close that
/// toplevel (`xdg_toplevel.close`). The client decides whether and how to
/// close; DisplayOS never tears down client objects on its behalf. Returns
/// false when no live toplevel maps to the window.
pub(crate) fn wayland_request_toplevel_close(window_id: u16) -> bool {
    if window_id < WAYLAND_WINDOW_BASE {
        return false;
    }
    let mut guard = WAYLAND_RUNTIME.lock();
    let Some(runtime) = guard.as_mut() else {
        return false;
    };
    for client in runtime.clients.iter_mut() {
        let toplevel_id = client
            .toplevels
            .iter()
            .find(|(_, top)| top.window_id() == window_id)
            .map(|(id, _)| *id);
        if let Some(toplevel_id) = toplevel_id {
            queue_event(client, toplevel_id, XDG_TOPLEVEL_EVT_CLOSE, &[]);
            return true;
        }
    }
    false
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaylandResizeOutcome {
    Requested,
    NotReady,
    NotFound,
    InvalidSize,
}

/// Send a new size to the real client. Do not mutate the compositor's backing
/// dimensions here: only the client's subsequent buffer commit does that.
pub(crate) fn wayland_request_toplevel_resize(
    window_id: u16,
    width: i32,
    height: i32,
) -> WaylandResizeOutcome {
    use crate::ui::window::configure::ConfigureSize;
    let Some(size) = ConfigureSize::new(width, height) else {
        return WaylandResizeOutcome::InvalidSize;
    };
    let Some((fbw, fbh)) = crate::drivers::framebuffer::fb_size() else {
        return WaylandResizeOutcome::NotReady;
    };
    if !size.fits(fbw, fbh) {
        return WaylandResizeOutcome::InvalidSize;
    }
    let now_ms = crate::orchestrator::monotonic_ms();
    let mut guard = WAYLAND_RUNTIME.lock();
    let Some(runtime) = guard.as_mut() else {
        return WaylandResizeOutcome::NotReady;
    };
    queue_window_resize(&mut runtime.clients, window_id, None, size, now_ms)
}

/// The display changed size: tell every client's bound wl_output its new
/// mode and geometry, and let each toplevel hear its bounds again with its
/// next configure. Tiled windows get that configure from the tile reflow.
pub(crate) fn wayland_display_mode_changed() {
    let mut guard = WAYLAND_RUNTIME.lock();
    let Some(runtime) = guard.as_mut() else {
        return;
    };
    for client in runtime.clients.iter_mut() {
        let outputs: Vec<(u32, u32)> = client
            .objects
            .iter()
            .filter(|(_, role)| **role == ObjectRole::Output)
            .map(|(&id, _)| (id, client.resource_versions.get(&id).copied().unwrap_or(1)))
            .collect();
        for (output_id, version) in outputs {
            queue_output_state(client, output_id, version);
        }
        let xdg_outputs: Vec<u32> = client
            .objects
            .iter()
            .filter(|(_, role)| **role == ObjectRole::XdgOutput)
            .map(|(&id, _)| id)
            .collect();
        for xdg_output in xdg_outputs {
            queue_xdg_output_state(client, xdg_output);
        }
        for top in client.toplevels.values_mut() {
            top.told_bounds = false;
        }
    }
}

fn queue_window_resize(
    clients: &mut [WaylandClient],
    window_id: u16,
    owner: Option<crate::ui::window::ownership::WindowLease>,
    size: crate::ui::window::configure::ConfigureSize,
    now_ms: u64,
) -> WaylandResizeOutcome {
    use crate::ui::window::configure::resize_is_idle;
    for client in clients {
        let Some((toplevel_id, top)) = client
            .toplevels
            .iter()
            .find(|(_, top)| top.window_id() == window_id)
            .map(|(id, top)| (*id, *top))
        else {
            continue;
        };
        let Some(window) = top.window else {
            continue;
        };
        if owner.is_some_and(|expected| expected != window)
            || !window.belongs_to(client.tag, toplevel_id)
            || crate::ui::compositor::wayland_window_backing_rect(window).is_none()
        {
            return WaylandResizeOutcome::NotFound;
        }
        let Some(xdg_surface_id) = client
            .surfaces
            .get(&top.wl_surface_id)
            .map(|surface| surface.xdg_surface_id)
        else {
            return WaylandResizeOutcome::NotReady;
        };
        let Some(xdg) = client.xdg_surfaces.get(&xdg_surface_id) else {
            return WaylandResizeOutcome::NotReady;
        };
        if !resize_is_idle(
            top.visible && xdg.mapped_ready,
            xdg.configured_serial,
            xdg.acked_serial,
        ) {
            return WaylandResizeOutcome::NotReady;
        }
        client
            .toplevels
            .get_mut(&toplevel_id)
            .unwrap()
            .configure_size = Some(size);
        return if queue_xdg_configure_pair(client, now_ms, xdg_surface_id, toplevel_id, false)
            .is_some()
        {
            WaylandResizeOutcome::Requested
        } else {
            WaylandResizeOutcome::NotReady
        };
    }
    WaylandResizeOutcome::NotFound
}
