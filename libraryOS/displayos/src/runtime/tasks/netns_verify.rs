#[cfg(feature = "verify-net-namespace")]
use kagiroi_compat_rt::net_socket as net_socket_verify;

#[cfg(feature = "verify-net-namespace")]
#[derive(Clone, Copy, Debug)]
enum NetNamespaceVerifyStep {
    Idle,
    Start,
    Reset { deadline_ms: u64 },
    Init { deadline_ms: u64 },
    Ready { deadline_ms: u64 },
    Bind { deadline_ms: u64, attempts: u32 },
    ExtSend { deadline_ms: u64 },
    LoopSend { deadline_ms: u64 },
    LoopRecv { deadline_ms: u64 },
    TcpOpen { deadline_ms: u64 },
    TcpSend { deadline_ms: u64 },
    TcpRecv { deadline_ms: u64 },
    TcpClose { deadline_ms: u64 },
    Done,
}

#[cfg(feature = "verify-net-namespace")]
#[derive(Clone, Copy, Debug)]
struct NetNamespaceVerifyCtx {
    step: NetNamespaceVerifyStep,
    start_ms: u64,
    sock_id: u32,
    tcp_sock: u32,
}

#[cfg(feature = "verify-net-namespace")]
impl NetNamespaceVerifyCtx {
    const fn new() -> Self {
        Self {
            step: NetNamespaceVerifyStep::Idle,
            start_ms: 0,
            sock_id: 0,
            tcp_sock: 0,
        }
    }

    fn reset(&mut self) {
        *self = Self::new();
    }
}

#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_CTX: Mutex<NetNamespaceVerifyCtx> =
    Mutex::new(NetNamespaceVerifyCtx::new());
#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_RESET_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_INIT_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_READY_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
#[cfg(feature = "verify-net-namespace")]
static NET_NAMESPACE_VERIFY_OPS_READINESS_LOGGED: AtomicBool = AtomicBool::new(false);

#[cfg(feature = "verify-net-namespace")]
#[inline(always)]
fn net_namespace_log_wait(
    counter: &AtomicU32,
    label: &'static str,
    now_ms: u64,
    deadline_ms: u64,
) {
    let n = counter.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if n <= 4 || n.is_power_of_two() {
        crate::serial_println!(
            "[SHELL] net_namespace step={} wait polls={} remain_ms={}",
            label,
            n,
            deadline_ms.saturating_sub(now_ms)
        );
    }
}

#[cfg(feature = "verify-net-namespace")]
pub(crate) fn schedule_net_namespace_verify() {
    if NET_NAMESPACE_VERIFY_STATE
        .compare_exchange(
            NET_NAMESPACE_VERIFY_STATE_IDLE,
            NET_NAMESPACE_VERIFY_STATE_PENDING,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        )
        .is_ok()
    {
        NET_NAMESPACE_VERIFY_CTX.lock().reset();
        NET_NAMESPACE_VERIFY_RESET_WAIT_LOG.store(0, AtomicOrdering::Release);
        NET_NAMESPACE_VERIFY_INIT_WAIT_LOG.store(0, AtomicOrdering::Release);
        NET_NAMESPACE_VERIFY_READY_WAIT_LOG.store(0, AtomicOrdering::Release);
        if NET_NAMESPACE_VERIFY_OPS_READINESS_LOGGED
            .compare_exchange(
                false,
                true,
                AtomicOrdering::AcqRel,
                AtomicOrdering::Acquire,
            )
            .is_ok()
        {
            crate::serial_println!("[OPS] remote_ops ready mode=display-fallback");
        }
        crate::serial_println!("[SHELL] net_namespace verify deferred (pending)");
    }
}

#[cfg(feature = "verify-net-namespace")]
pub(crate) fn run_net_namespace_verify_if_pending() -> bool {
    if NET_NAMESPACE_VERIFY_STATE.load(AtomicOrdering::Acquire)
        != NET_NAMESPACE_VERIFY_STATE_PENDING
    {
        return false;
    }
    if !namespace_registry::contains_flavor(LibOsFlavor::Network) {
        let _ = spawn_network_if_needed("verify_net_namespace_pending");
    }
    if !namespace_registry::contains_flavor(LibOsFlavor::Network) {
        static NET_NS_WAIT_LOG: AtomicU32 = AtomicU32::new(0);
        let n = NET_NS_WAIT_LOG.fetch_add(1, AtomicOrdering::Relaxed) + 1;
        if n <= 4 || n.is_power_of_two() {
            crate::serial_println!("[SHELL] net_namespace verify pending (waiting for networkos)");
        }
        return false;
    }
    if NET_NAMESPACE_VERIFY_STATE
        .compare_exchange(
            NET_NAMESPACE_VERIFY_STATE_PENDING,
            NET_NAMESPACE_VERIFY_STATE_RUNNING,
            AtomicOrdering::AcqRel,
            AtomicOrdering::Acquire,
        )
        .is_err()
    {
        return false;
    }
    if !bootinfo_has_virtio_net() {
        crate::serial_println!("[SHELL] net_namespace verify failed reason=no_virtio_net");
        NET_NAMESPACE_VERIFY_STATE.store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
        return true;
    }
    let mut ctx = NET_NAMESPACE_VERIFY_CTX.lock();
    ctx.reset();
    ctx.step = NetNamespaceVerifyStep::Start;
    true
}

#[cfg(feature = "verify-net-namespace")]
pub(crate) fn net_namespace_verify_tick() {
    for _ in 0..16 {
        if !net_namespace_verify_tick_once() {
            break;
        }
    }
}

#[cfg(feature = "verify-net-namespace")]
fn net_namespace_verify_tick_once() -> bool {
    if NET_NAMESPACE_VERIFY_STATE.load(AtomicOrdering::Acquire)
        != NET_NAMESPACE_VERIFY_STATE_RUNNING
    {
        return false;
    }
    let now_ms = orchestrator::monotonic_ms();
    let boot_info_ptr =
        libos_common::bootinfo::BOOTINFO_UVA as *const libos_common::bootinfo::BootInfo;
    let mut drive_reason: Option<&'static str> = None;
    let mut should_return = false;
    let mut continue_now = false;
    {
        let mut ctx = NET_NAMESPACE_VERIFY_CTX.lock();
        match ctx.step {
            NetNamespaceVerifyStep::Idle => {
                ctx.step = NetNamespaceVerifyStep::Start;
                continue_now = true;
            }
            NetNamespaceVerifyStep::Start => {
                ctx.start_ms = now_ms;
                crate::serial_println!(
                    "[SHELL] verify net_namespace run begin now_ms={}",
                    ctx.start_ms
                );
                if boot_info_ptr.is_null() {
                    net_namespace_verify_fail(&mut ctx, "bootinfo_missing");
                    should_return = true;
                } else {
                    let _ = spawn_network_if_needed("verify_net_namespace_start");
                    ctx.step = NetNamespaceVerifyStep::Reset {
                        deadline_ms: now_ms.saturating_add(NET_NAMESPACE_VERIFY_READY_TIMEOUT_MS),
                    };
                    crate::serial_println!("[SHELL] net_namespace step=reset_begin");
                    drive_reason = Some("verify_net_namespace_start");
                }
            }
            NetNamespaceVerifyStep::Reset { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "reset_timeout");
                    should_return = true;
                } else {
                    match net_socket_verify::reset_client_state_v1_try() {
                        Ok(()) => {
                            ctx.step = NetNamespaceVerifyStep::Init {
                                deadline_ms: now_ms
                                    .saturating_add(NET_NAMESPACE_VERIFY_READY_TIMEOUT_MS),
                            };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            net_namespace_log_wait(
                                &NET_NAMESPACE_VERIFY_RESET_WAIT_LOG,
                                "reset_wait",
                                now_ms,
                                deadline_ms,
                            );
                            drive_reason = Some("verify_net_namespace_reset");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace verify failed reason=reset err={:?}",
                                err
                            );
                            NET_NAMESPACE_VERIFY_STATE
                                .store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
                            ctx.step = NetNamespaceVerifyStep::Done;
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::Init { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "init_timeout");
                    should_return = true;
                } else {
                    match net_socket_verify::init_client_v1_from_bootinfo(
                        boot_info_ptr,
                        0,
                        DISPLAYOS_PID,
                        NET_NAMESPACE_VERIFY_NS,
                    ) {
                        Ok(()) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace v1 init ok net_ns=0x{:x}",
                                NET_NAMESPACE_VERIFY_NS
                            );
                            ctx.step = NetNamespaceVerifyStep::Ready {
                                deadline_ms: now_ms
                                    .saturating_add(NET_NAMESPACE_VERIFY_READY_TIMEOUT_MS),
                            };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            net_namespace_log_wait(
                                &NET_NAMESPACE_VERIFY_INIT_WAIT_LOG,
                                "init_wait",
                                now_ms,
                                deadline_ms,
                            );
                            drive_reason = Some("verify_net_namespace_init");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace verify failed reason=init err={:?}",
                                err
                            );
                            NET_NAMESPACE_VERIFY_STATE
                                .store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
                            ctx.step = NetNamespaceVerifyStep::Done;
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::Ready { deadline_ms } => {
                match net_socket_verify::client_ready_poll_v1() {
                    Ok(true) => {
                        crate::serial_println!(
                            "[SHELL] net_namespace step=ready_ok remain_ms={}",
                            deadline_ms.saturating_sub(now_ms)
                        );
                        ctx.step = NetNamespaceVerifyStep::Bind {
                            deadline_ms: now_ms
                                .saturating_add(NET_NAMESPACE_VERIFY_BIND_TIMEOUT_MS),
                            attempts: 0,
                        };
                        continue_now = true;
                    }
                    Ok(false) => {
                        if now_ms >= deadline_ms {
                            net_namespace_verify_fail(&mut ctx, "v1_ready_timeout");
                            should_return = true;
                        } else {
                            net_namespace_log_wait(
                                &NET_NAMESPACE_VERIFY_READY_WAIT_LOG,
                                "ready_wait",
                                now_ms,
                                deadline_ms,
                            );
                            drive_reason = Some("verify_net_namespace_ready");
                        }
                    }
                    Err(err) => {
                        crate::serial_println!(
                            "[SHELL] net_namespace verify failed reason=v1_ready err={:?}",
                            err
                        );
                        NET_NAMESPACE_VERIFY_STATE
                            .store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
                        ctx.step = NetNamespaceVerifyStep::Done;
                        should_return = true;
                    }
                }
            }
            NetNamespaceVerifyStep::Bind {
                deadline_ms,
                attempts,
            } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "bind_timeout");
                    should_return = true;
                } else {
                    if attempts == 0 {
                        crate::serial_println!(
                            "[SHELL] net_namespace step=bind_begin remain_ms={}",
                            deadline_ms.saturating_sub(now_ms)
                        );
                    }
                    match net_socket_verify::udp_bind_v1(NET_NAMESPACE_VERIFY_PORT) {
                        Ok(sock) => {
                            ctx.sock_id = sock;
                            crate::serial_println!(
                                "[SHELL] net_namespace bind ok port={} sock={}",
                                NET_NAMESPACE_VERIFY_PORT,
                                sock
                            );
                            ctx.step = NetNamespaceVerifyStep::ExtSend {
                                deadline_ms: now_ms.saturating_add(5_000),
                            };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            let next_attempts = attempts.saturating_add(1);
                            if next_attempts <= 4 || next_attempts.is_power_of_two() {
                                crate::serial_println!(
                                    "[SHELL] net_namespace bind WouldBlock attempts={} port={}",
                                    next_attempts,
                                    NET_NAMESPACE_VERIFY_PORT
                                );
                            }
                            ctx.step = NetNamespaceVerifyStep::Bind {
                                deadline_ms,
                                attempts: next_attempts,
                            };
                            drive_reason = Some("verify_net_namespace_bind");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace verify failed reason=bind err={:?}",
                                err
                            );
                            NET_NAMESPACE_VERIFY_STATE
                                .store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
                            ctx.step = NetNamespaceVerifyStep::Done;
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::ExtSend { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "external_send");
                    should_return = true;
                } else {
                    match net_socket_verify::udp_send_v1(
                        ctx.sock_id,
                        [10, 0, 2, 2],
                        NET_NAMESPACE_VERIFY_PORT,
                        NET_NAMESPACE_VERIFY_PAYLOAD_EXT,
                    ) {
                        Ok(()) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace deny failed op=send dst=10.0.2.2:{}",
                                NET_NAMESPACE_VERIFY_PORT
                            );
                            net_namespace_verify_fail(&mut ctx, "external_send");
                            should_return = true;
                        }
                        Err(Error::PermissionDenied) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace deny ok op=send dst=10.0.2.2:{}",
                                NET_NAMESPACE_VERIFY_PORT
                            );
                            ctx.step = NetNamespaceVerifyStep::LoopSend {
                                deadline_ms: now_ms.saturating_add(10_000),
                            };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_send_ext");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace deny failed op=send err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "external_send");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::LoopSend { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "loop_send");
                    should_return = true;
                } else {
                    match net_socket_verify::udp_send_v1(
                        ctx.sock_id,
                        [127, 0, 0, 1],
                        NET_NAMESPACE_VERIFY_PORT,
                        NET_NAMESPACE_VERIFY_PAYLOAD_LOOP,
                    ) {
                        Ok(()) => {
                            ctx.step = NetNamespaceVerifyStep::LoopRecv { deadline_ms };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_send_loop");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace loopback send failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "loop_send");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::LoopRecv { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "loop_recv");
                    should_return = true;
                } else {
                    let mut buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                    let mut src_ip = [0u8; 4];
                    let mut src_port: u16 = 0;
                    match net_socket_verify::udp_recv_v1(
                        ctx.sock_id,
                        &mut buf,
                        &mut src_ip,
                        &mut src_port,
                    ) {
                        Ok(n) => {
                            let n = n.min(abi::net::NET_SOCK_MAX_PAYLOAD);
                            let expected = NET_NAMESPACE_VERIFY_PAYLOAD_LOOP;
                            if src_ip == [127, 0, 0, 1]
                                && src_port == NET_NAMESPACE_VERIFY_PORT
                                && n == expected.len()
                                && &buf[..n] == expected
                            {
                                crate::serial_println!(
                                    "[SHELL] net_namespace loopback ok port={} len={}",
                                    NET_NAMESPACE_VERIFY_PORT,
                                    n
                                );
                                ctx.step = NetNamespaceVerifyStep::TcpOpen {
                                    deadline_ms: now_ms.saturating_add(10_000),
                                };
                                continue_now = true;
                            } else {
                                crate::serial_println!(
                                    "[SHELL] net_namespace loopback mismatch src={}.{}.{}.{}:{} len={}",
                                    src_ip[0],
                                    src_ip[1],
                                    src_ip[2],
                                    src_ip[3],
                                    src_port,
                                    n
                                );
                                net_namespace_verify_fail(&mut ctx, "loop_recv");
                                should_return = true;
                            }
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_recv_loop");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace loopback recv failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "loop_recv");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::TcpOpen { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "tcp_open");
                    should_return = true;
                } else {
                    match net_socket_verify::tcp_open_v1(
                        [127, 0, 0, 1],
                        NET_NAMESPACE_VERIFY_PORT,
                    ) {
                        Ok(sock) => {
                            ctx.tcp_sock = sock;
                            ctx.step = NetNamespaceVerifyStep::TcpSend { deadline_ms };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_tcp_open");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace tcp open failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "tcp_open");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::TcpSend { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "tcp_send");
                    should_return = true;
                } else {
                    match net_socket_verify::tcp_send_v1(
                        ctx.tcp_sock,
                        NET_NAMESPACE_VERIFY_PAYLOAD_TCP,
                    ) {
                        Ok(()) => {
                            ctx.step = NetNamespaceVerifyStep::TcpRecv { deadline_ms };
                            continue_now = true;
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_tcp_send");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace tcp send failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "tcp_send");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::TcpRecv { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "tcp_recv");
                    should_return = true;
                } else {
                    let mut tcp_buf = [0u8; abi::net::NET_SOCK_MAX_PAYLOAD];
                    match net_socket_verify::tcp_recv_v1(ctx.tcp_sock, &mut tcp_buf) {
                        Ok(n) => {
                            let n = n.min(abi::net::NET_SOCK_MAX_PAYLOAD);
                            let expected = NET_NAMESPACE_VERIFY_PAYLOAD_TCP;
                            if n == expected.len() && &tcp_buf[..n] == expected {
                                ctx.step = NetNamespaceVerifyStep::TcpClose { deadline_ms };
                                continue_now = true;
                            } else {
                                crate::serial_println!(
                                    "[SHELL] net_namespace tcp recv mismatch len={} expect_len={}",
                                    n,
                                    expected.len()
                                );
                                net_namespace_verify_fail(&mut ctx, "tcp_recv");
                                should_return = true;
                            }
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_tcp_recv");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace tcp recv failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "tcp_recv");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::TcpClose { deadline_ms } => {
                if now_ms >= deadline_ms {
                    net_namespace_verify_fail(&mut ctx, "tcp_close");
                    should_return = true;
                } else {
                    match net_socket_verify::tcp_close_v1(ctx.tcp_sock) {
                        Ok(()) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace verify ok net_ns=0x{:x} port={}",
                                NET_NAMESPACE_VERIFY_NS,
                                NET_NAMESPACE_VERIFY_PORT
                            );
                            crate::serial_println!("[SHELL] verify net_namespace run end");
                            NET_NAMESPACE_VERIFY_STATE
                                .store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
                            ctx.step = NetNamespaceVerifyStep::Done;
                            should_return = true;
                        }
                        Err(Error::WouldBlock) => {
                            drive_reason = Some("verify_net_namespace_tcp_close");
                        }
                        Err(err) => {
                            crate::serial_println!(
                                "[SHELL] net_namespace tcp close failed err={:?}",
                                err
                            );
                            net_namespace_verify_fail(&mut ctx, "tcp_close");
                            should_return = true;
                        }
                    }
                }
            }
            NetNamespaceVerifyStep::Done => {
                should_return = true;
            }
        }
    }
    if should_return {
        return false;
    }
    if let Some(reason) = drive_reason {
        net_namespace_drive(reason);
        return true;
    }
    continue_now
}

#[cfg(feature = "verify-net-namespace")]
#[inline(always)]
fn net_namespace_waitset() -> libos_common::task::WaitSet {
    libos_common::task::WaitSet::IPC_STOR | libos_common::task::WaitSet::TIMER0
}

#[cfg(feature = "verify-net-namespace")]
#[inline(always)]
fn net_namespace_can_block_wait() -> bool {
    net_socket_verify::resp_doorbell_event_id_v1() != 0
        || net_socket_verify::resp_doorbell_event_id() != 0
}

#[cfg(feature = "verify-net-namespace")]
fn net_namespace_drive(reason: &'static str) {
    request_network_progress(reason);
    // doorbell が有効な場合は IPC_STOR 待機へ寄せ、polling 偏重を避ける。
    // fallback として TIMER0 を常に同時指定し、待機が固着しないようにする。
    let waitset = net_namespace_waitset();
    if net_namespace_can_block_wait() {
        kagiroi_rt::wait::cooperate(Some(NETWORKOS_PID), waitset);
    } else {
        kagiroi_rt::wait::cooperate_nohang(Some(NETWORKOS_PID), waitset);
    }
    net_wait_tick();
}

#[cfg(feature = "verify-net-namespace")]
fn net_namespace_verify_fail(ctx: &mut NetNamespaceVerifyCtx, reason: &'static str) {
    crate::serial_println!("[SHELL] net_namespace verify failed reason={}", reason);
    NET_NAMESPACE_VERIFY_STATE.store(NET_NAMESPACE_VERIFY_STATE_DONE, AtomicOrdering::Release);
    ctx.step = NetNamespaceVerifyStep::Done;
}
