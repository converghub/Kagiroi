use kagiroi_compat_rt::{self as net_host_setup, net_socket as net_socket_setup};

// static duplicates removed (defined above)

pub(crate) fn udec_print(mut v: u64) {
    let mut tmp = [0u8; 20];
    let mut n = 0usize;
    if v == 0 {
        tmp[n] = b'0';
        n += 1;
    } else {
        while v > 0 {
            tmp[n] = b'0' + (v % 10) as u8;
            n += 1;
            v /= 10;
        }
    }
    while n > 0 {
        n -= 1;
        framebuffer::write_char(tmp[n] as char);
    }
}

pub(crate) const PREEMPT_BUFFER_CAP: usize = 8;

pub(crate) fn drain_preempted_events(
    active_cores: usize,
) -> HVec<(u32, usize), PREEMPT_BUFFER_CAP> {
    drain_preempted_events_arch(active_cores)
}

#[cfg(target_arch = "x86_64")]
fn drain_preempted_events_arch(
    active_cores: usize,
) -> HVec<(u32, usize), PREEMPT_BUFFER_CAP> {
    let mut events: HVec<(u32, usize), PREEMPT_BUFFER_CAP> = HVec::new();
    for core_id in 0..active_cores.min(8) {
        while events.len() < PREEMPT_BUFFER_CAP {
            let Ok(pid) = kagiroi_rt::process::sched_fetch_preempted_legacy(core_id) else {
                break;
            };
            if pid == 0 {
                break;
            }
            ioos::sched::mark_preempted(pid, core_id);
            let _ = events.push((pid, core_id));
        }
    }
    events
}

#[cfg(not(target_arch = "x86_64"))]
fn drain_preempted_events_arch(
    active_cores: usize,
) -> HVec<(u32, usize), PREEMPT_BUFFER_CAP> {
    let mut events: HVec<(u32, usize), PREEMPT_BUFFER_CAP> = HVec::new();
    let cores = active_cores.min(8);
    for core_id in 0..cores {
        while events.len() < PREEMPT_BUFFER_CAP {
            let event = match kagiroi_rt::process::sched_preempt_event_query(core_id) {
                Ok(event) => event,
                Err(_) => break,
            };
            if event.state != abi::sched::PREEMPT_EVENT_STATE_PUBLISHED {
                break;
            }
            let applied = match ioos::sched::apply_preempted_event(event) {
                Ok(outcome) => outcome,
                Err(_) => break,
            };
            if applied == ioos::sched::PreemptEventApplyOutcome::Applied {
                let _ = events.push((event.pid, core_id));
                crate::serial_println!(
                    "[SCHED][core{}] quantum preempt pid={} token={}",
                    core_id,
                    event.pid,
                    event.token
                );
            }
            if kagiroi_rt::process::sched_preempt_event_ack(&event).is_err() {
                break;
            }
        }
    }
    events
}

// ---- Minimal user process spawner (L5-4 demo) ----

macro_rules! include_user_kex {
    ($name:literal) => {
        include_bytes!(concat!(env!("KAGIROI_KEX_DIR"), "/", $name, ".kex"))
    };
}

#[cfg(all(feature = "bignum-release-consumer", target_os = "none"))]
pub(crate) static HELLO_BIN: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/release-hello.kex"));
#[cfg(not(all(feature = "bignum-release-consumer", target_os = "none")))]
pub(crate) static HELLO_BIN: &[u8] = include_user_kex!("hello_world");
pub(crate) static WIN_HELLO_BIN: &[u8] = include_user_kex!("win_hello");
pub(crate) static PROC_IPC_DEMO_BIN: &[u8] = include_user_kex!("proc_ipc_demo");
pub(crate) static ORCHESTRATOROS_BIN: &[u8] = &[];
// Kernel 側で予約している NetworkOS の PID（storage::NETWORKOS_PID と同値）
pub(crate) const ORCHESTRATOROS_PID: u32 = 1;
pub(crate) const DISPLAYOS_PID: u32 = 2;
pub(crate) const NETWORKOS_PID: u32 = 4;
pub(crate) const DIAGNOSTICSOS_PID: u32 = 5;
// 0=unknown, 1=false, 2=true
pub(crate) static BOOTINFO_HAS_NET_CACHE: AtomicU8 = AtomicU8::new(0);
pub(crate) const NETWORK_PROGRESS_MIN_INTERVAL_MS: u64 = 30;
pub(crate) const NETWORK_PROGRESS_KEEPALIVE_MIN_INTERVAL_MS: u64 = 120;

fn network_keepalive_min_interval_ms() -> u64 {
    if libos_common::scheduler::default_affinity_mask().count_ones() <= 1 {
        NETWORK_PROGRESS_KEEPALIVE_MIN_INTERVAL_MS
    } else {
        NETWORK_PROGRESS_MIN_INTERVAL_MS
    }
}

fn network_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let mut raw: [libos_common::proc::ProcStatEntryV1; 32] =
        [libos_common::proc::ProcStatEntryV1::default(); 32];
    if let Some((_meta, count)) = ioos::sched::proc_stats(&mut raw) {
        return raw.iter().take(count).any(|entry| entry.pid == pid);
    }
    false
}

/// True when NetworkOS is known to run: it registered, or its process is in
/// the kernel's table.
pub(crate) fn network_service_alive() -> bool {
    namespace_registry::contains_flavor(LibOsFlavor::Network) || network_pid_alive(NETWORKOS_PID)
}

fn register_network_namespace_if_alive(pid_hint: u32, reason: &'static str) -> bool {
    if namespace_registry::contains_flavor(LibOsFlavor::Network) {
        return true;
    }
    let pid = if pid_hint == 0 {
        NETWORKOS_PID
    } else {
        pid_hint
    };
    if !network_pid_alive(pid) {
        return false;
    }
    let plan = namespace_registry::build_plan(LibOsFlavor::Network);
    namespace_registry::register(pid, plan.namespace_config(), &plan, LibOsFlavor::Network);
    let _ = crate::orchestrator::spawn::spawn_enqueue_control_mark_spawned(
        orchestrator::ORCH_NODE_NETWORK,
        pid,
        "network_namespace_alive",
    );
    crate::serial_println!(
        "[NET] network namespace register (pid alive) pid={} reason={}",
        pid,
        reason
    );
    true
}

pub(crate) fn drive_networkos_once(reason: &'static str) {
    if gpu_perf_visual_quiet_mode() {
        let _ = reason;
        return;
    }
    let outcome = progress::request_progress(
        progress::ProgressTarget::Service(progress::ServiceId::Network),
        progress::ProgressAction::ServiceKick,
        0,
        progress::ProgressReason::from_legacy(reason),
        "net_drive_once",
    );
    if matches!(
        outcome,
        progress::ProgressResult::Deferred(_)
            | progress::ProgressResult::Backpressured(_)
            | progress::ProgressResult::Rejected(progress::ProgressReject::QueueFull)
    ) {
        request_deferred_network_progress(0, reason);
    }
}

fn network_progress_target() -> progress::ProgressTarget {
    progress::ProgressTarget::Service(progress::ServiceId::Network)
}

fn request_deferred_network_progress(min_interval_ms: u64, reason: &'static str) {
    progress::request_deferred_progress(
        progress::ProgressTarget::Service(progress::ServiceId::Network),
        progress::ProgressAction::ServiceKick,
        min_interval_ms,
        progress::ProgressReason::from_legacy(reason),
    );
}

pub(crate) fn request_network_progress(reason: &'static str) {
    if gpu_perf_visual_quiet_mode() {
        let _ = reason;
        return;
    }
    match progress::request_progress(
        network_progress_target(),
        progress::ProgressAction::ServiceKick,
        NETWORK_PROGRESS_MIN_INTERVAL_MS,
        progress::ProgressReason::from_legacy(reason),
        "net_req",
    ) {
        progress::ProgressResult::Progressed => {}
        progress::ProgressResult::Deferred(_)
        | progress::ProgressResult::Backpressured(_)
        | progress::ProgressResult::Rejected(progress::ProgressReject::QueueFull) => {
            request_deferred_network_progress(NETWORK_PROGRESS_MIN_INTERVAL_MS, reason);
        }
        progress::ProgressResult::Rejected(progress::ProgressReject::InvalidTarget) => {}
        progress::ProgressResult::Error(err) => {
            static NET_PROGRESS_ERR_LOG: AtomicU32 = AtomicU32::new(0);
            let ticket = NET_PROGRESS_ERR_LOG.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if ticket <= 8 || ticket.is_power_of_two() {
                crate::serial_println!(
                    "[SCHED][HANDOFF] net_req err={:?} reason={}",
                    err,
                    reason
                );
            }
        }
    }
}

pub(crate) fn request_network_keepalive_progress() {
    if gpu_perf_visual_quiet_mode() {
        return;
    }
    let min_interval_ms = network_keepalive_min_interval_ms();
    let now_ms = orchestrator::monotonic_ms();
    if crate::ui::runtime::input_recent(now_ms, 80) {
        request_deferred_network_progress(
            min_interval_ms.max(NETWORK_PROGRESS_KEEPALIVE_MIN_INTERVAL_MS),
            "net_keepalive_input_hot",
        );
        return;
    }
    match progress::request_progress(
        network_progress_target(),
        progress::ProgressAction::ServiceKick,
        min_interval_ms,
        progress::ProgressReason::from_legacy("net_keepalive"),
        "net_keepalive",
    ) {
        progress::ProgressResult::Progressed => {}
        progress::ProgressResult::Deferred(_)
        | progress::ProgressResult::Backpressured(_)
        | progress::ProgressResult::Rejected(progress::ProgressReject::QueueFull) => {
            request_deferred_network_progress(min_interval_ms, "net_keepalive");
        }
        progress::ProgressResult::Rejected(progress::ProgressReject::InvalidTarget) => {}
        progress::ProgressResult::Error(err) => {
            static NET_KEEPALIVE_PROGRESS_ERR_LOG: AtomicU32 = AtomicU32::new(0);
            let ticket = NET_KEEPALIVE_PROGRESS_ERR_LOG.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            if ticket <= 8 || ticket.is_power_of_two() {
                crate::serial_println!(
                    "[SCHED][HANDOFF] net_keepalive err={:?} min_ms={}",
                    err,
                    min_interval_ms
                );
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum UdpDemoState {
    Idle,
    Binding {
        port: u16,
        deadline_ms: u64,
        attempts: u32,
        last_err: Option<Error>,
    },
    Armed {
        port: u16,
        sock: u32,
        deadline_ms: u64,
    },
    Sending {
        port: u16,
        sock: u32,
        deadline_ms: u64,
        src_ip: [u8; 4],
        src_port: u16,
        payload_len: u16,
    },
}

pub(crate) static UDP_DEMO_STATE: Mutex<UdpDemoState> = Mutex::new(UdpDemoState::Idle);
pub(crate) static UDP_DEMO_PAYLOAD: Mutex<[u8; abi::net::NET_SOCK_MAX_PAYLOAD]> =
    Mutex::new([0; abi::net::NET_SOCK_MAX_PAYLOAD]);
pub(crate) const UDP_DEMO_VERIFY_PAYLOAD: &[u8] = b"kagiroi-udp-socket";

pub(crate) fn udp_demo_start(port: u16) {
    let mut guard = UDP_DEMO_STATE.lock();
    if !matches!(*guard, UdpDemoState::Idle) {
        framebuffer::write_str("[udp] demo already running\n");
        return;
    }
    net_socket_setup::reset_client_state();
    let now = orchestrator::monotonic_ms();
    let deadline_ms = now.saturating_add(90_000);
    *guard = UdpDemoState::Binding {
        port,
        deadline_ms,
        attempts: 0,
        last_err: None,
    };
    framebuffer::write_str("[udp] demo start\n");
    crate::serial_println!(
        "[NET] udp socket demo start port={} now_ms={} deadline_ms={}",
        port,
        now,
        deadline_ms
    );
}

fn udp_demo_try_echo_once_v1_fallback(
    port: u16,
    deadline_ms: u64,
    boot_info_ptr: *const BootInfo,
) -> bool {
    let hard_deadline = deadline_ms.min(orchestrator::monotonic_ms().saturating_add(25_000));
    let client_net_ns = net_host_setup::exo_namespace_query(0)
        .map(|cfg| cfg.net.raw())
        .unwrap_or(0);

    let sock = loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::init_client_v1_from_bootinfo(
            boot_info_ptr,
            0,
            DISPLAYOS_PID,
            client_net_ns,
        ) {
            Ok(()) => {}
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                drive_networkos_once("udp_demo_fast_v1_init");
                continue;
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket v1 fallback init failed err={:?}", err);
                return false;
            }
        }

        match net_socket_setup::udp_bind_v1(port) {
            Ok(sock) => {
                framebuffer::write_str("[udp] demo armed\n");
                crate::serial_println!(
                    "[NET] udp socket demo armed port={} sock={} mode=v1_fallback",
                    port,
                    sock
                );
                break sock;
            }
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                drive_networkos_once("udp_demo_fast_v1_bind");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket v1 fallback bind failed err={:?}", err);
                return false;
            }
        }
    };

    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let mut src_ip = [0u8; 4];
    let mut src_port = 0u16;
    let (payload_len, payload) = loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::udp_recv_v1(sock, &mut buf, &mut src_ip, &mut src_port) {
            Ok(n) => {
                let payload_len = (n.min(buf.len())) as u16;
                let mut payload = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                payload[..payload_len as usize].copy_from_slice(&buf[..payload_len as usize]);
                let expected = UDP_DEMO_VERIFY_PAYLOAD;
                let recv_len = payload_len as usize;
                if recv_len != expected.len() || payload[..recv_len] != expected[..expected.len()] {
                    static UDP_DEMO_FAST_V1_SKIP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
                    let ticket =
                        UDP_DEMO_FAST_V1_SKIP_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                    if ticket <= 4 || ticket.is_power_of_two() {
                        crate::serial_println!(
                            "[NET] udp socket demo skip unexpected payload src={}.{}.{}.{}:{} len={} expect={}",
                            src_ip[0],
                            src_ip[1],
                            src_ip[2],
                            src_ip[3],
                            src_port,
                            payload_len,
                            expected.len()
                        );
                    }
                    drive_networkos_once("udp_demo_fast_v1_recv_skip");
                    continue;
                }
                crate::serial_println!(
                    "[NET] udp socket demo rx {}.{}.{}.{}:{} len={}",
                    src_ip[0],
                    src_ip[1],
                    src_ip[2],
                    src_ip[3],
                    src_port,
                    payload_len
                );
                break (payload_len, payload);
            }
            Err(Error::WouldBlock) => {
                drive_networkos_once("udp_demo_fast_v1_recv");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket v1 fallback recv failed err={:?}", err);
                return false;
            }
        }
    };

    loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::udp_send_v1(
            sock,
            src_ip,
            src_port,
            &payload[..payload_len as usize],
        ) {
            Ok(()) => {
                framebuffer::write_str("[udp] demo ok\n");
                crate::serial_println!("[NET] udp socket demo ok");
                return true;
            }
            Err(Error::WouldBlock) => {
                drive_networkos_once("udp_demo_fast_v1_send");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket v1 fallback send failed err={:?}", err);
                return false;
            }
        }
    }
}

pub(crate) fn udp_demo_try_echo_once(
    port: u16,
    deadline_ms: u64,
    boot_info_ptr: *const BootInfo,
) -> bool {
    // Verify-scenario mode: complete the net-socket(v0) demo within a single tick call so that
    // input backlog / autoscript cannot stall hostfwd echo threads.
    let hard_deadline = deadline_ms.min(orchestrator::monotonic_ms().saturating_add(25_000));

    // Ensure NetworkOS exists (best-effort) and drive it opportunistically.
    let _ = spawn_network_if_needed("udp_demo_fastpath");
    if !net_socket_setup::has_client_v0_caps(boot_info_ptr) {
        static UDP_DEMO_V0_CAP_MISS_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
        let ticket = UDP_DEMO_V0_CAP_MISS_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if ticket <= 4 || ticket.is_power_of_two() {
            crate::serial_println!("[NET] udp socket demo v0 caps unavailable; fallback=v1");
        }
        return udp_demo_try_echo_once_v1_fallback(port, deadline_ms, boot_info_ptr);
    }

    // Init + bind.
    let sock = loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::init_client_from_bootinfo(boot_info_ptr) {
            Ok(()) => {}
            Err(Error::NotFound) => {
                drive_networkos_once("udp_demo_fast_init");
                continue;
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket init failed (fast) err={:?}", err);
                return false;
            }
        }

        match net_socket_setup::udp_bind(port) {
            Ok(sock) => {
                framebuffer::write_str("[udp] demo armed\n");
                crate::serial_println!("[NET] udp socket demo armed port={} sock={}", port, sock);
                break sock;
            }
            Err(Error::WouldBlock) | Err(Error::NotFound) => {
                drive_networkos_once("udp_demo_fast_bind");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket bind failed (fast) err={:?}", err);
                return false;
            }
        }
    };

    // Recv one datagram.
    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
    let mut src_ip = [0u8; 4];
    let mut src_port = 0u16;
    let (payload_len, payload) = loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::udp_recv(sock, &mut buf, &mut src_ip, &mut src_port) {
            Ok(n) => {
                let payload_len = (n.min(buf.len())) as u16;
                let mut payload = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                payload[..payload_len as usize].copy_from_slice(&buf[..payload_len as usize]);
                let expected = UDP_DEMO_VERIFY_PAYLOAD;
                let recv_len = payload_len as usize;
                if recv_len != expected.len() || payload[..recv_len] != expected[..expected.len()] {
                    static UDP_DEMO_FAST_V0_SKIP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
                    let ticket =
                        UDP_DEMO_FAST_V0_SKIP_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
                    if ticket <= 4 || ticket.is_power_of_two() {
                        crate::serial_println!(
                            "[NET] udp socket demo skip unexpected payload src={}.{}.{}.{}:{} len={} expect={}",
                            src_ip[0],
                            src_ip[1],
                            src_ip[2],
                            src_ip[3],
                            src_port,
                            payload_len,
                            expected.len()
                        );
                    }
                    drive_networkos_once("udp_demo_fast_recv_skip");
                    continue;
                }
                crate::serial_println!(
                    "[NET] udp socket demo rx {}.{}.{}.{}:{} len={}",
                    src_ip[0],
                    src_ip[1],
                    src_ip[2],
                    src_ip[3],
                    src_port,
                    payload_len
                );
                break (payload_len, payload);
            }
            Err(Error::WouldBlock) => {
                drive_networkos_once("udp_demo_fast_recv");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket recv failed (fast) err={:?}", err);
                return false;
            }
        }
    };

    // Echo back.
    loop {
        let now = orchestrator::monotonic_ms();
        if now >= hard_deadline {
            return false;
        }
        match net_socket_setup::udp_send(sock, src_ip, src_port, &payload[..payload_len as usize]) {
            Ok(()) => {
                framebuffer::write_str("[udp] demo ok\n");
                crate::serial_println!("[NET] udp socket demo ok");
                return true;
            }
            Err(Error::WouldBlock) => {
                drive_networkos_once("udp_demo_fast_send");
            }
            Err(err) => {
                crate::serial_println!("[NET] udp socket send failed (fast) err={:?}", err);
                return false;
            }
        }
    }
}

pub(crate) fn udp_demo_tick() {
    let now = orchestrator::monotonic_ms();
    let boot_info_ptr =
        libos_common::bootinfo::BOOTINFO_UVA as *const libos_common::bootinfo::BootInfo;

    let state_snapshot = { *UDP_DEMO_STATE.lock() };
    let mut next = state_snapshot;
    match state_snapshot {
        UdpDemoState::Idle => {}
        UdpDemoState::Binding {
            port,
            deadline_ms,
            attempts,
            last_err,
        } => {
            if now >= deadline_ms {
                crate::shell::commands::fail_said("[udp] bind timeout\n");
                crate::serial_println!(
                    "[NET] udp socket bind timeout port={} attempts={} last_err={:?}",
                    port,
                    attempts,
                    last_err
                );
                next = UdpDemoState::Idle;
            } else {
                if cfg!(feature = "verify-net-socket") {
                    if udp_demo_try_echo_once(port, deadline_ms, boot_info_ptr) {
                        next = UdpDemoState::Idle;
                    }
                } else {
                    let _ = spawn_network_if_needed("udp_demo");
                    if let Err(err) = net_socket_setup::init_client_from_bootinfo(boot_info_ptr) {
                        let attempts = attempts.saturating_add(1);
                        let last_err = Some(err);
                        if attempts < 8 || attempts.is_power_of_two() {
                            crate::serial_println!(
                                "[NET] udp socket init retry attempts={} err={:?}",
                                attempts,
                                err
                            );
                        }
                        if matches!(err, Error::NotFound) {
                            // v0 client init depends on NetworkOS initialising the resp ring header.
                            // Drive NetworkOS once to avoid a deadlock where init keeps retrying but the
                            // server never gets scheduled.
                            request_network_progress("udp_demo_init_nf");
                        }
                        next = UdpDemoState::Binding {
                            port,
                            deadline_ms,
                            attempts,
                            last_err,
                        };
                    } else {
                        match net_socket_setup::udp_bind(port) {
                            Ok(sock) => {
                                framebuffer::write_str("[udp] demo armed\n");
                                crate::serial_println!(
                                    "[NET] udp socket demo armed port={} sock={}",
                                    port,
                                    sock
                                );
                                next = UdpDemoState::Armed {
                                    port,
                                    sock,
                                    deadline_ms: now.saturating_add(60_000),
                                };
                            }
                            Err(Error::WouldBlock) => {
                                request_network_progress("udp_demo_bind");
                                let attempts = attempts.saturating_add(1);
                                if attempts < 8 || attempts.is_power_of_two() {
                                    crate::serial_println!(
                                        "[NET] udp socket bind retry attempts={} err=WouldBlock",
                                        attempts
                                    );
                                }
                                next = UdpDemoState::Binding {
                                    port,
                                    deadline_ms,
                                    attempts,
                                    last_err: Some(Error::WouldBlock),
                                };
                            }
                            Err(Error::NotFound) => {
                                request_network_progress("udp_demo_bind_nf");
                                let attempts = attempts.saturating_add(1);
                                if attempts < 8 || attempts.is_power_of_two() {
                                    crate::serial_println!(
                                        "[NET] udp socket bind retry attempts={} err=NotFound",
                                        attempts
                                    );
                                }
                                next = UdpDemoState::Binding {
                                    port,
                                    deadline_ms,
                                    attempts,
                                    last_err: Some(Error::NotFound),
                                };
                            }
                            Err(err) => {
                                crate::shell::commands::fail_said("[udp] bind failed\n");
                                crate::serial_println!(
                                    "[NET] udp socket bind failed port={} err={:?}",
                                    port,
                                    err
                                );
                                next = UdpDemoState::Idle;
                            }
                        }
                    }
                }
            }
        }
        UdpDemoState::Armed {
            port,
            sock,
            deadline_ms,
        } => {
            if now >= deadline_ms {
                crate::shell::commands::fail_said("[udp] demo timeout\n");
                crate::serial_println!(
                    "[NET] udp socket demo timeout port={} sock={} waited_ms={}",
                    port,
                    sock,
                    60_000u64
                );
                next = UdpDemoState::Idle;
            } else {
                let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                let mut src_ip = [0u8; 4];
                let mut src_port = 0u16;
                match net_socket_setup::udp_recv(sock, &mut buf, &mut src_ip, &mut src_port) {
                    Ok(n) => {
                        let payload_len = (n.min(buf.len())) as u16;
                        let mut payload = UDP_DEMO_PAYLOAD.lock();
                        payload[..payload_len as usize]
                            .copy_from_slice(&buf[..payload_len as usize]);
                        crate::serial_println!(
                            "[NET] udp socket demo rx {}.{}.{}.{}:{} len={}",
                            src_ip[0],
                            src_ip[1],
                            src_ip[2],
                            src_ip[3],
                            src_port,
                            payload_len
                        );
                        next = UdpDemoState::Sending {
                            port,
                            sock,
                            deadline_ms: now.saturating_add(20_000),
                            src_ip,
                            src_port,
                            payload_len,
                        };
                    }
                    Err(Error::WouldBlock) => {
                        request_network_progress("udp_demo_recv");
                    }
                    Err(err) => {
                        crate::shell::commands::fail_said("[udp] demo recv failed\n");
                        crate::serial_println!("[NET] udp socket demo recv failed err={:?}", err);
                        next = UdpDemoState::Idle;
                    }
                }
            }
        }
        UdpDemoState::Sending {
            port,
            sock,
            deadline_ms,
            src_ip,
            src_port,
            payload_len,
        } => {
            if now >= deadline_ms {
                crate::shell::commands::fail_said("[udp] demo send timeout\n");
                crate::serial_println!("[NET] udp socket demo send failed err=timeout");
                next = UdpDemoState::Idle;
            } else {
                let payload = UDP_DEMO_PAYLOAD.lock();
                match net_socket_setup::udp_send(
                    sock,
                    src_ip,
                    src_port,
                    &payload[..payload_len as usize],
                ) {
                    Ok(()) => {
                        framebuffer::write_str("[udp] demo ok\n");
                        crate::serial_println!("[NET] udp socket demo ok");
                        next = UdpDemoState::Idle;
                    }
                    Err(Error::WouldBlock) => {
                        request_network_progress("udp_demo_send");
                    }
                    Err(err) => {
                        crate::shell::commands::fail_said("[udp] demo send failed\n");
                        crate::serial_println!("[NET] udp socket demo send failed err={:?}", err);
                        next = UdpDemoState::Idle;
                    }
                }
            }
        }
    }

    if !matches!(state_snapshot, UdpDemoState::Idle) && matches!(next, UdpDemoState::Idle) {
        net_socket_setup::reset_client_state();
    }
    *UDP_DEMO_STATE.lock() = next;
}

pub(crate) const NET_NAMESPACE_VERIFY_NS: u32 = 1;
pub(crate) const NET_NAMESPACE_VERIFY_PORT: u16 = 12001;
pub(crate) const NET_NAMESPACE_VERIFY_PAYLOAD_EXT: &[u8] = b"kagiroi-netns-ext";
pub(crate) const NET_NAMESPACE_VERIFY_PAYLOAD_LOOP: &[u8] = b"kagiroi-netns-loop";
pub(crate) const NET_NAMESPACE_VERIFY_PAYLOAD_TCP: &[u8] = b"kagiroi-netns-tcp";
#[cfg(feature = "verify-net-namespace")]
const NET_NAMESPACE_VERIFY_STATE_IDLE: u8 = 0;
#[cfg(feature = "verify-net-namespace")]
const NET_NAMESPACE_VERIFY_STATE_PENDING: u8 = 1;
#[cfg(feature = "verify-net-namespace")]
const NET_NAMESPACE_VERIFY_STATE_RUNNING: u8 = 2;
#[cfg(feature = "verify-net-namespace")]
const NET_NAMESPACE_VERIFY_STATE_DONE: u8 = 3;
const NET_NAMESPACE_VERIFY_READY_TIMEOUT_MS: u64 = 30_000;
const NET_NAMESPACE_VERIFY_BIND_TIMEOUT_MS: u64 = 30_000;
#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_STATE: AtomicU8 = AtomicU8::new(NET_NAMESPACE_VERIFY_STATE_IDLE);
