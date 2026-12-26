#[derive(Clone, Copy)]
enum WaylandLadderLevel {
    L0,
    L1,
    L2,
    L3,
    L4,
    L5,
    L6,
    L7,
    L8,
    L9,
    L10,
    L11,
    L12,
    L13,
    L14,
    L15,
}

impl WaylandLadderLevel {
    fn code(self) -> u16 {
        match self {
            WaylandLadderLevel::L0 => 0,
            WaylandLadderLevel::L1 => 1,
            WaylandLadderLevel::L2 => 2,
            WaylandLadderLevel::L3 => 3,
            WaylandLadderLevel::L4 => 4,
            WaylandLadderLevel::L5 => 5,
            WaylandLadderLevel::L6 => 6,
            WaylandLadderLevel::L7 => 7,
            WaylandLadderLevel::L8 => 8,
            WaylandLadderLevel::L9 => 9,
            WaylandLadderLevel::L10 => 10,
            WaylandLadderLevel::L11 => 11,
            WaylandLadderLevel::L12 => 12,
            WaylandLadderLevel::L13 => 13,
            WaylandLadderLevel::L14 => 14,
            WaylandLadderLevel::L15 => 15,
        }
    }

    fn label(self) -> &'static str {
        match self {
            WaylandLadderLevel::L0 => "L0",
            WaylandLadderLevel::L1 => "L1",
            WaylandLadderLevel::L2 => "L2",
            WaylandLadderLevel::L3 => "L3",
            WaylandLadderLevel::L4 => "L4",
            WaylandLadderLevel::L5 => "L5",
            WaylandLadderLevel::L6 => "L6",
            WaylandLadderLevel::L7 => "L7",
            WaylandLadderLevel::L8 => "L8",
            WaylandLadderLevel::L9 => "L9",
            WaylandLadderLevel::L10 => "L10",
            WaylandLadderLevel::L11 => "L11",
            WaylandLadderLevel::L12 => "L12",
            WaylandLadderLevel::L13 => "L13",
            WaylandLadderLevel::L14 => "L14",
            WaylandLadderLevel::L15 => "L15",
        }
    }
}

fn wayland_ladder_client_pid(client: &WaylandClient) -> u32 {
    if client.peer_pid != 0 {
        client.peer_pid
    } else {
        client.pid_hint
    }
}

fn wayland_ladder_session_id(client: &WaylandClient) -> u64 {
    client.display_session.id.raw()
}

fn wayland_ladder_log_client_connected(
    tag: u32,
    fd: i32,
    peer_pid: u32,
    raw_peer_pid: u32,
    peer_uid: u32,
    peer_gid: u32,
) {
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=client_connected pid={} tag={} fd={} raw_peer_pid={} peer_uid={} peer_gid={}",
        WaylandLadderLevel::L0.label(),
        peer_pid,
        tag,
        fd,
        raw_peer_pid,
        peer_uid,
        peer_gid
    );
}

fn wayland_ladder_log_display_alive(client: &WaylandClient) {
    emit_presentable_surface_wayland_client_edge(
        client,
        abi::klog2::KlogEventId::WaylandRuntimeObserved,
        0,
        0,
    );
    emit_presentable_surface_wayland_client_edge(
        client,
        abi::klog2::KlogEventId::WaylandClientAttached,
        0,
        0,
    );
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=display_alive pid={} tag={} display_id=1",
        WaylandLadderLevel::L1.label(),
        wayland_ladder_client_pid(client),
        client.tag
    );
}

fn wayland_ladder_log_registry_seen(client: &WaylandClient, registry_id: u32) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::WaylandRegistrySeen,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: 0,
            object_id: registry_id,
            serial: 0,
            level: WaylandLadderLevel::L2.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=registry_seen pid={} tag={} registry_id={}",
        WaylandLadderLevel::L2.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        registry_id
    );
}

fn wayland_ladder_global_advertised_level(interface: &str) -> Option<WaylandLadderLevel> {
    match interface {
        WAYLAND_IFACE_COMPOSITOR => Some(WaylandLadderLevel::L3),
        WAYLAND_IFACE_XDG_WM_BASE => Some(WaylandLadderLevel::L6),
        _ => None,
    }
}

fn wayland_ladder_bound_level(role: ObjectRole) -> Option<WaylandLadderLevel> {
    match role {
        ObjectRole::Compositor => Some(WaylandLadderLevel::L4),
        ObjectRole::XdgWmBase => Some(WaylandLadderLevel::L7),
        _ => None,
    }
}

fn wayland_ladder_log_global_advertised(
    client: &WaylandClient,
    registry_id: u32,
    name: u32,
    interface: &str,
    version: u32,
) {
    let Some(level) = wayland_ladder_global_advertised_level(interface) else {
        return;
    };
    let exact_event = match interface {
        WAYLAND_IFACE_COMPOSITOR => Some(abi::klog2::KlogEventId::WlCompositorAdvertised),
        WAYLAND_IFACE_XDG_WM_BASE => Some(abi::klog2::KlogEventId::XdgWmBaseAdvertised),
        _ => None,
    };
    if let Some(event) = exact_event {
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: 0,
            object_id: name,
            serial: 0,
            level: level.code(),
            flags: 0,
        });
    }
    if interface == WAYLAND_IFACE_XDG_WM_BASE {
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::WaylandGlobalAdvertised,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: 0,
            object_id: name,
            serial: 0,
            level: level.code(),
            flags: 0,
        });
    }
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=global_advertised pid={} tag={} registry_id={} iface={} name={} ver={}",
        level.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        registry_id,
        interface,
        name,
        version
    );
}

fn wayland_ladder_log_global_bound(
    client: &WaylandClient,
    role: ObjectRole,
    name: u32,
    interface: &str,
    version: u32,
    object_id: u32,
) {
    let Some(level) = wayland_ladder_bound_level(role) else {
        return;
    };
    if role == ObjectRole::Compositor {
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::WlCompositorBound,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: 0,
            object_id,
            serial: 0,
            level: level.code(),
            flags: 0,
        });
    }
    if role == ObjectRole::XdgWmBase {
        let session_id = wayland_ladder_session_id(client);
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::WaylandRegistryBind,
            session_id,
            client_id: client.tag,
            surface_id: 0,
            object_id,
            serial: 0,
            level: level.code(),
            flags: 0,
        });
        crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::XdgBound,
            session_id,
            client_id: client.tag,
            surface_id: 0,
            object_id,
            serial: 0,
            level: level.code(),
            flags: 0,
        });
    }
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=global_bound proof_source=structured proof_status=accepted pid={} tag={} client_tag={} iface={} name={} ver={} object={} object_id={}",
        level.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        interface,
        name,
        version,
        object_id,
        object_id
    );
}

fn wayland_ladder_log_surface_created(client: &WaylandClient, surface_id: u32) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::WlSurfaceCreated,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id,
            object_id: surface_id,
            serial: 0,
            level: WaylandLadderLevel::L5.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=surface_created proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wl_surface_id={} surface_id={} surface_concrete=1",
        WaylandLadderLevel::L5.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        surface_id,
        surface_id
    );
}

fn wayland_ladder_log_xdg_ping_pong(client: &WaylandClient, wm_base_id: u32, serial: u32) {
    if serial == 0 {
        return;
    }
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=xdg_ping_pong proof_source=structured proof_status=accepted pid={} tag={} wm_base_id={} serial={}",
        WaylandLadderLevel::L8.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        wm_base_id,
        serial
    );
}

fn wayland_ladder_log_xdg_surface_created(
    client: &WaylandClient,
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::GetXdgSurface,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: wl_surface_id,
            object_id: xdg_surface_id,
            serial: 0,
            level: WaylandLadderLevel::L9.code(),
            flags: 0,
        });
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::XdgSurfaceCreated,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: wl_surface_id,
            object_id: xdg_surface_id,
            serial: 0,
            level: WaylandLadderLevel::L9.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=xdg_surface_created proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} xdg_surface_id={}",
        WaylandLadderLevel::L9.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        wm_base_id,
        wl_surface_id,
        xdg_surface_id
    );
}

fn wayland_ladder_log_xdg_toplevel_created(
    client: &WaylandClient,
    wm_base_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    wl_surface_id: u32,
) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::GetToplevel,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: wl_surface_id,
            object_id: toplevel_id,
            serial: 0,
            level: WaylandLadderLevel::L10.code(),
            flags: 0,
        });
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::XdgToplevelCreated,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: xdg_surface_id,
            object_id: toplevel_id,
            serial: 0,
            level: WaylandLadderLevel::L10.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=xdg_toplevel_created proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={}",
        WaylandLadderLevel::L10.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        wm_base_id,
        wl_surface_id,
        xdg_surface_id,
        toplevel_id
    );
}

fn wayland_ladder_log_configure_sent(
    client: &WaylandClient,
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    serial: u32,
) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::ConfigureSent,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: wl_surface_id,
            object_id: xdg_surface_id,
            serial,
            level: WaylandLadderLevel::L11.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=configure_sent proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} serial={}",
        WaylandLadderLevel::L11.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        wm_base_id,
        wl_surface_id,
        xdg_surface_id,
        toplevel_id,
        serial,
        serial
    );
}

fn wayland_ladder_log_ack_configure_seen(
    client: &WaylandClient,
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    configured_serial: u32,
    serial: u32,
) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::AckConfigureSeen,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id: wl_surface_id,
            object_id: xdg_surface_id,
            serial,
            level: WaylandLadderLevel::L12.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=ack_configure proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} serial={}",
        WaylandLadderLevel::L12.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        client.tag,
        wm_base_id,
        wl_surface_id,
        xdg_surface_id,
        toplevel_id,
        configured_serial,
        serial,
        serial
    );
}

struct WaylandLadderLifecycleLog<'a> {
    client: &'a WaylandClient,
    wm_base_id: u32,
    wl_surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
    configured_serial: u32,
    acked_serial: u32,
    commit_sequence: u64,
}

fn wayland_ladder_log_commit_after_configure(entry: WaylandLadderLifecycleLog<'_>) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::CommitAfterAckSeen,
            session_id: wayland_ladder_session_id(entry.client),
            client_id: entry.client.tag,
            surface_id: entry.wl_surface_id,
            object_id: entry.xdg_surface_id,
            serial: entry.configured_serial,
            level: WaylandLadderLevel::L13.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=commit_after_configure proof_source=structured proof_status=accepted pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} commit_sequence={} presentable=1",
        WaylandLadderLevel::L13.label(),
        wayland_ladder_client_pid(entry.client),
        entry.client.tag,
        entry.client.tag,
        entry.wm_base_id,
        entry.wl_surface_id,
        entry.xdg_surface_id,
        entry.toplevel_id,
        entry.configured_serial,
        entry.acked_serial,
        entry.commit_sequence
    );
}

fn wayland_ladder_log_window_ready_candidate(entry: WaylandLadderLifecycleLog<'_>) {
    crate::trace::klog2::emit_wayland_window_ready(
        wayland_ladder_session_id(entry.client),
        entry.client.tag,
        entry.wl_surface_id,
        entry.xdg_surface_id,
        entry.toplevel_id,
        entry.configured_serial,
        WaylandLadderLevel::L14.code(),
    );
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=window_ready_candidate proof_source=structured proof_status=observed proof_class=wayland_lifecycle_window_ready_candidate window_ready_proof=0 pid={} tag={} client_tag={} wm_base_id={} wl_surface_id={} surface_id={} xdg_surface_id={} toplevel_id={} configured_serial={} acked_serial={} commit_sequence={} surface_concrete=1 presentable=1 toplevel_concrete=1 window_ready=1",
        WaylandLadderLevel::L14.label(),
        wayland_ladder_client_pid(entry.client),
        entry.client.tag,
        entry.client.tag,
        entry.wm_base_id,
        entry.wl_surface_id,
        entry.wl_surface_id,
        entry.xdg_surface_id,
        entry.toplevel_id,
        entry.configured_serial,
        entry.acked_serial,
        entry.commit_sequence
    );
}

fn wayland_ladder_log_first_frame_ready(
    client: &WaylandClient,
    surface_id: u32,
    xdg_surface_id: u32,
    toplevel_id: u32,
) {
    crate::trace::klog2::emit_wayland_edge(crate::trace::klog2::WaylandEdgeEvent {
            event: abi::klog2::KlogEventId::FirstFrameReady,
            session_id: wayland_ladder_session_id(client),
            client_id: client.tag,
            surface_id,
            object_id: toplevel_id,
            serial: 0,
            level: WaylandLadderLevel::L15.code(),
            flags: 0,
        });
    wayland_log!(
        "[WAYLAND][LADDER] level={} event=first_frame_ready proof_source=scanout proof_status=observed window_ready_proof=0 pid={} tag={} wl_surface_id={} xdg_surface_id={} toplevel_id={}",
        WaylandLadderLevel::L15.label(),
        wayland_ladder_client_pid(client),
        client.tag,
        surface_id,
        xdg_surface_id,
        toplevel_id
    );
}
