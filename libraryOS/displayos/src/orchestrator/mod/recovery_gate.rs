use kagiroi_compat_rt as lc_display_recovery_gate;
use kagiroi_compat_rt::net_socket;

#[inline(always)]
fn should_prefer_v1_network_heartbeat(
    v1_resp_event_id: u32,
    v1_heartbeat_event_id: u32,
) -> bool {
    v1_resp_event_id != 0 || v1_heartbeat_event_id != 0
}

fn encode_heartbeat_fail_closed_error(err: libos_common::Error) -> u32 {
    match err {
        libos_common::Error::InvalidArgument => 1,
        libos_common::Error::PermissionDenied => 2,
        libos_common::Error::NotFound => 3,
        libos_common::Error::WouldBlock => 4,
        libos_common::Error::IOError => 5,
    }
}

fn decode_heartbeat_fail_closed_error(code: u32) -> Option<libos_common::Error> {
    match code {
        1 => Some(libos_common::Error::InvalidArgument),
        2 => Some(libos_common::Error::PermissionDenied),
        3 => Some(libos_common::Error::NotFound),
        4 => Some(libos_common::Error::WouldBlock),
        5 => Some(libos_common::Error::IOError),
        _ => None,
    }
}

fn fail_close_network_heartbeat(err: libos_common::Error) -> libos_common::Error {
    let code = encode_heartbeat_fail_closed_error(err);
    let _ = NETWORK_HEARTBEAT_FAIL_CLOSED_ERR.compare_exchange(
        0,
        code,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
    let ticket = NETWORK_HEARTBEAT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    if ticket <= 4 || ticket.is_power_of_two() {
        crate::serial_println!("[ORCH][NET] heartbeat fail-closed err={:?}", err);
    }
    err
}

fn drive_network_heartbeat(now_ms: u64) -> Result<bool, libos_common::Error> {
    if option_env!("KAGIROI_GPU_PERF_MODE").is_some() {
        return Ok(false);
    }
    if let Some(err) = decode_heartbeat_fail_closed_error(
        NETWORK_HEARTBEAT_FAIL_CLOSED_ERR.load(Ordering::Acquire),
    ) {
        return Err(err);
    }
    let event_id = net_socket::resp_doorbell_event_id();
    let mut v1_resp_event_id = net_socket::resp_doorbell_event_id_v1();
    let mut v1_event_id = net_socket::heartbeat_doorbell_event_id_v1();
    if event_id == 0 || should_prefer_v1_network_heartbeat(v1_resp_event_id, v1_event_id) {
        if v1_event_id != 0 {
            NETWORK_HEARTBEAT_INIT_PENDING.store(false, Ordering::Release);
            let poll_next = NETWORK_HEARTBEAT_POLL_NEXT_MS.load(Ordering::Acquire);
            if poll_next != 0 && now_ms < poll_next {
                return Ok(false);
            }
            NETWORK_HEARTBEAT_POLL_NEXT_MS.store(
                now_ms.saturating_add(NETWORK_HEARTBEAT_POLL_INTERVAL_MS),
                Ordering::Release,
            );
            return match net_socket::poll_heartbeat_doorbell_signals_v1() {
                Ok(true) => Ok(true),
                Ok(false) => Ok(false),
                Err(libos_common::Error::NotFound) => {
                    net_socket::reset_heartbeat_doorbell_event_id_v1();
                    NETWORK_HEARTBEAT_INIT_PENDING.store(true, Ordering::Release);
                    NETWORK_HEARTBEAT_INIT_NEXT_MS.store(0, Ordering::Release);
                    NETWORK_HEARTBEAT_POLL_NEXT_MS.store(0, Ordering::Release);
                    Ok(false)
                }
                Err(err) => Err(fail_close_network_heartbeat(err)),
            };
        }
        if !NETWORK_HEARTBEAT_INIT_PENDING.load(Ordering::Acquire) {
            if crate::namespace_registry::contains_flavor(crate::LibOsFlavor::Network) {
                NETWORK_HEARTBEAT_INIT_PENDING.store(true, Ordering::Release);
                NETWORK_HEARTBEAT_INIT_NEXT_MS.store(0, Ordering::Release);
            } else {
                return Ok(false);
            }
        }
        let next = NETWORK_HEARTBEAT_INIT_NEXT_MS.load(Ordering::Acquire);
        if next != 0 && now_ms < next {
            return Ok(false);
        }
        let boot_info_ptr =
            libos_common::bootinfo::BOOTINFO_UVA as *const libos_common::bootinfo::BootInfo;
        let mut ready = false;

        if v1_event_id == 0 {
            let client_net_ns = lc_display_recovery_gate::exo_namespace_query(0)
                .map(|cfg| cfg.net.raw())
                .unwrap_or(0);
            match net_socket::init_client_v1_from_bootinfo(
                boot_info_ptr,
                0,
                crate::DISPLAYOS_PID,
                client_net_ns,
            ) {
                Ok(()) => {
                    v1_resp_event_id = net_socket::resp_doorbell_event_id_v1();
                    v1_event_id = net_socket::heartbeat_doorbell_event_id_v1();
                    if v1_event_id != 0 {
                        ready = true;
                        let ticket =
                            NETWORK_HEARTBEAT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                        if ticket <= 2 {
                            crate::serial_println!(
                                "[ORCH] network heartbeat doorbell ready event_id={} v1=1",
                                v1_event_id
                            );
                        }
                    }
                }
                Err(err @ libos_common::Error::NotFound)
                | Err(err @ libos_common::Error::WouldBlock) => {
                    let ticket = NETWORK_HEARTBEAT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                    if ticket <= 4 || ticket.is_power_of_two() {
                        crate::serial_println!(
                            "[ORCH][NET] heartbeat init(v1) retry err={:?}",
                            err
                        );
                    }
                }
                Err(err) => return Err(fail_close_network_heartbeat(err)),
            }
        }

        if !ready && !should_prefer_v1_network_heartbeat(v1_resp_event_id, v1_event_id) {
            match net_socket::init_client_from_bootinfo(boot_info_ptr) {
                Ok(()) => {
                    let event_id = net_socket::resp_doorbell_event_id();
                    if event_id != 0 {
                        ready = true;
                        let ticket =
                            NETWORK_HEARTBEAT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                        if ticket <= 2 {
                            crate::serial_println!(
                                "[ORCH] network heartbeat doorbell ready event_id={}",
                                event_id
                            );
                        }
                    }
                }
                Err(err @ libos_common::Error::NotFound)
                | Err(err @ libos_common::Error::WouldBlock) => {
                    let ticket = NETWORK_HEARTBEAT_LOG_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                    if ticket <= 4 || ticket.is_power_of_two() {
                        crate::serial_println!("[ORCH][NET] heartbeat init retry err={:?}", err);
                    }
                }
                Err(err) => return Err(fail_close_network_heartbeat(err)),
            }
        }

        if ready {
            NETWORK_HEARTBEAT_INIT_PENDING.store(false, Ordering::Release);
            NETWORK_HEARTBEAT_INIT_NEXT_MS.store(0, Ordering::Release);
            NETWORK_HEARTBEAT_POLL_NEXT_MS.store(0, Ordering::Release);
        } else {
            NETWORK_HEARTBEAT_INIT_NEXT_MS.store(
                now_ms.saturating_add(NETWORK_HEARTBEAT_INIT_RETRY_MS),
                Ordering::Release,
            );
        }
        if event_id == 0 || should_prefer_v1_network_heartbeat(v1_resp_event_id, v1_event_id) {
            return Ok(false);
        }
    }

    let poll_next = NETWORK_HEARTBEAT_POLL_NEXT_MS.load(Ordering::Acquire);
    if poll_next != 0 && now_ms < poll_next {
        return Ok(false);
    }
    NETWORK_HEARTBEAT_POLL_NEXT_MS.store(
        now_ms.saturating_add(NETWORK_HEARTBEAT_POLL_INTERVAL_MS),
        Ordering::Release,
    );
    match net_socket::poll_resp_doorbell_signals() {
        Ok(true) => Ok(true),
        Ok(false) => Ok(false),
        Err(libos_common::Error::NotFound) => {
            net_socket::reset_resp_doorbell_event_id();
            NETWORK_HEARTBEAT_INIT_PENDING.store(true, Ordering::Release);
            NETWORK_HEARTBEAT_INIT_NEXT_MS.store(0, Ordering::Release);
            NETWORK_HEARTBEAT_POLL_NEXT_MS.store(0, Ordering::Release);
            Ok(false)
        }
        Err(err) => Err(fail_close_network_heartbeat(err)),
    }
}

pub(crate) fn record_service_namespace(node: &str, namespace: abi::namespace::NamespaceConfig) {
    let _ = namespace;
    crate::serial_println!(
        "[ORCH] service_namespace blocked node={} owner=orchestrator_admin",
        node
    );
}
