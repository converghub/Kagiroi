use crate::serial_println;
use crate::{connection, ipc_only, runtime, virtio};
use abi::bootchk::BootchkOk;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};
use kagiroi_compat_rt as lc;
use kagiroi_rt::WaitSet;
use kagiroi_rt::wait::{wait, wait_nohang};
use libos_common::Error;
use libos_common::bootinfo::{BOOTINFO_UVA, BootInfo};
use memoryos::pager;

static STARTED: AtomicBool = AtomicBool::new(false);
static BOOTCHK_LOGGED: AtomicBool = AtomicBool::new(false);
static NET_NOTFOUND_LOGGED: AtomicBool = AtomicBool::new(false);
static NET_INIT_DISABLED: AtomicBool = AtomicBool::new(false);
static NET_INIT_DISABLED_LOGGED: AtomicBool = AtomicBool::new(false);
static YIELD_ERR_LOGGED: AtomicBool = AtomicBool::new(false);

struct NetState(UnsafeCell<Option<virtio::VirtioNet>>);
// A registered wait can re-enter at the service entry point. Keep the
// socket table next to the persistent IPC lanes, never on that stack.
struct IpcOnlyRuntime {
    lanes: Option<ipc_only::NetIpcOnly>,
    server: ipc_only::Offline,
}
struct IpcOnlyState(UnsafeCell<IpcOnlyRuntime>);

unsafe impl Sync for NetState {}
unsafe impl Sync for IpcOnlyState {}

impl NetState {
    const fn new() -> Self {
        Self(UnsafeCell::new(None))
    }

    unsafe fn is_none(&self) -> bool {
        unsafe { self.with_mut(|state| state.is_none()) }
    }

    unsafe fn with_mut<R>(&self, f: impl FnOnce(&mut Option<virtio::VirtioNet>) -> R) -> R {
        unsafe { f(&mut *self.0.get()) }
    }
}

static NET: NetState = NetState::new();

impl IpcOnlyState {
    const fn new() -> Self {
        Self(UnsafeCell::new(IpcOnlyRuntime {
            lanes: None,
            server: ipc_only::Offline::new(),
        }))
    }

    unsafe fn with_mut<R>(&self, f: impl FnOnce(&mut IpcOnlyRuntime) -> R) -> R {
        unsafe { f(&mut *self.0.get()) }
    }
}

static IPC_ONLY: IpcOnlyState = IpcOnlyState::new();
static IPC_ONLY_INIT_ERR_LOGGED: AtomicBool = AtomicBool::new(false);

#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
fn selection(runtime: &mut IpcOnlyRuntime) -> bool {
    runtime
        .lanes
        .as_mut()
        .is_some_and(|ipc| ipc.selected_image(&runtime.server))
}

type PollResult = (bool, Option<u32>, bool);

/// # Safety
/// The dispatcher owns a live, shared BootInfo and a unique Option<PollResult>
/// until this turn returns. Their types come from the same linked library.
#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
pub unsafe fn resident_turn(boot: *mut (), out: *mut ()) {
    // SAFETY: see this function's contract. No borrow crosses a wait.
    let (info, result) = unsafe {
        (
            &*boot.cast::<BootInfo>(),
            &mut *out.cast::<Option<PollResult>>(),
        )
    };
    *result = Some(poll_ipc_only_socket(info));
}

#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
fn poll_offline(boot: &BootInfo) -> PollResult {
    let mut result: Option<PollResult> = None;
    // SAFETY: the single owner releases this borrow before invoking the turn.
    let next = unsafe { IPC_ONLY.with_mut(selection) };
    // SAFETY: both images use this exact entry signature and layout.
    let ok = unsafe {
        libos_common::resident::invoke(
            next,
            core::ptr::from_ref(boot).cast_mut().cast(),
            core::ptr::from_mut(&mut result).cast(),
        )
    };
    if ok && let Some(out) = result {
        return out;
    }
    loop {
        wait(WaitSet::IPC_STOR);
    }
}

#[cfg(not(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
)))]
fn poll_offline(boot: &BootInfo) -> PollResult {
    poll_ipc_only_socket(boot)
}

/// One poll of the Kernel's network connections (stage B4-1), answered by
/// `server`. Returns whether there was an event.
#[inline(always)]
fn poll_connections(server: &mut impl connection::Server) -> bool {
    connection::with(|connections| connections.poll(server)).unwrap_or(false)
}

/// Diagnostic (`connection::SUMMARY`): the connections' sockets every two
/// seconds of the virtual counter.
fn summarize(server: &impl connection::Server) {
    static LAST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let (now, hz): (u64, u64);
    // SAFETY: EL0 reads the virtual counter and its frequency.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    unsafe {
        core::arch::asm!("isb", "mrs {t}, cntvct_el0", "mrs {f}, cntfrq_el0",
            t = out(reg) now, f = out(reg) hz, options(nostack, preserves_flags));
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        now = 0;
        hz = 1;
    }
    let last = LAST.load(Ordering::Relaxed);
    if hz == 0 || now.wrapping_sub(last) < hz.saturating_mul(2) {
        return;
    }
    LAST.store(now, Ordering::Relaxed);
    static LOOPS: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);
    let loops = LOOPS.fetch_add(1, Ordering::Relaxed);
    let (held, counters) = connection::state();
    let mut line = alloc::string::String::new();
    let _ = core::fmt::write(
        &mut line,
        format_args!(
            "[NET][inet_summary] tick={} held={} opened={} served={} refused={} revoked={} delivered={} role=diagnostic_fallback",
            loops,
            held,
            counters.opened,
            counters.served,
            counters.refused,
            counters.revoked,
            counters.delivered
        ),
    );
    crate::serial::serial_line(&line);
    for line in connection::summary(server) {
        crate::serial::serial_line(&line);
    }
}

/// One poll of the ipc-only socket lanes: (did work, client to hand off to,
/// a response retry is pending).
#[inline(always)]
fn poll_ipc_only_socket(boot_info: &BootInfo) -> (bool, Option<u32>, bool) {
    // SAFETY: as for NET above, the single NetworkOS loop owns this state.
    // Release the borrow before entering a registered wait or handing off.
    let result = unsafe {
        IPC_ONLY.with_mut(|runtime| {
            let (mut did_work, wake_pid, retry) =
                poll_ipc_lanes(boot_info, &mut runtime.lanes, &runtime.server);
            #[cfg(all(
                feature = "resident-images",
                target_os = "none",
                target_arch = "aarch64"
            ))]
            if selection(runtime) != (libos_common::resident::executing() == 2) {
                return (true, wake_pid, retry);
            }
            // A connection does not depend on successful v0/v1 IPC mapping.
            did_work |= poll_connections(&mut runtime.server);
            did_work |= connection::sweep(&runtime.server);
            (did_work, wake_pid, retry)
        })
    };
    let _ = crate::trace::publish_artifact_stream_tick();
    result
}

fn poll_ipc_lanes(
    boot_info: &BootInfo,
    state: &mut Option<ipc_only::NetIpcOnly>,
    server: &ipc_only::Offline,
) -> (bool, Option<u32>, bool) {
    if state.is_none() {
        match ipc_only::NetIpcOnly::new(boot_info) {
            Ok(ipc) => {
                IPC_ONLY_INIT_ERR_LOGGED.store(false, Ordering::Relaxed);
                *state = Some(ipc);
            }
            Err(err) => {
                if !IPC_ONLY_INIT_ERR_LOGGED.swap(true, Ordering::Relaxed) {
                    serial_println!("[NET][sock] ipc-only init err={:?}", err);
                }
                return (false, None, false);
            }
        }
    }
    state
        .as_mut()
        .map(|ipc| {
            let did_work = ipc.poll(server);
            let wake_pid = ipc.take_wake_pid();
            (did_work, wake_pid, ipc.response_retry_pending())
        })
        .unwrap_or((false, None, false))
}

/// Waits used by the NetworkOS loop. They are the shared `kagiroi_rt`
/// registered-wait contract; NetworkOS keeps no scheduler hint, retry or
/// per-architecture fallback of its own.
///
/// Idle without a NIC is event-only: every socket client rings the request
/// doorbell on an empty -> non-empty ring (`DoorbellGovernor`), and that
/// doorbell is IPC_STOR. No timer is needed while nothing is in flight.
const IDLE_WAIT: WaitSet = WaitSet::IPC_STOR;
/// The one periodic duty of the idle loop: a response held because the
/// client's response lane was full is retried on this deadline, since the
/// client draining its lane does not signal NetworkOS.
const RESPONSE_RETRY_MS: u64 = 1;

/// Idle boundary of the socket loops: event-only, or the retry deadline
/// while a response is held.
#[inline(always)]
fn idle_wait(response_retry_pending: bool) {
    if response_retry_pending {
        let _ = kagiroi_rt::wait::try_wait_completion_timeout(
            IDLE_WAIT | WaitSet::TIMER0,
            Some(RESPONSE_RETRY_MS),
        );
    } else {
        wait(IDLE_WAIT);
    }
}

/// After work for one client whose response is ready, hand the CPU to that
/// exact client with the Kernel's directed yield. A refused handoff changes
/// nothing else: the loop polls again and reaches its registered wait.
#[inline(always)]
fn hand_off_to_client(target_pid: u32) {
    if let Err(err) = lc::exo_yield_to(target_pid) {
        if !YIELD_ERR_LOGGED.swap(true, Ordering::Relaxed) {
            serial_println!("[NET][WARN] exo_yield_to(pid={}) err={:?}", target_pid, err);
        }
    } else {
        YIELD_ERR_LOGGED.store(false, Ordering::Relaxed);
    }
}

/// One loop step that did work: let the waiting client run if there is one,
/// otherwise cross a non-blocking boundary and keep polling.
#[inline(always)]
fn after_work(wake_pid: Option<u32>) {
    match wake_pid {
        Some(pid) => hand_off_to_client(pid),
        None => wait_nohang(WaitSet::TIMER0),
    }
}

/// エントリーポイント（暫定）
pub fn entry_main() -> ! {
    runtime::init_heap();
    pager::init_tracker();
    if STARTED
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_ok()
    {
        serial_println!("[NET] networkos start (virtio-net bringup)");
        #[cfg(all(
            feature = "resident-images",
            target_os = "none",
            target_arch = "aarch64"
        ))]
        if !libos_common::resident::ready() {
            loop {
                wait(WaitSet::IPC_STOR);
            }
        }
        let log_route = if option_env!("KAGIROI_NET_LOG_ROUTE_SERIAL").is_some() {
            0
        } else {
            1
        };
        crate::serial::set_log_route(log_route);
        // ring 未接続時に route=1 のバイナリ SLOG が serial.log へ漏れるため、
        // 起動時の固定メッセージは serial_println! のみを使用する。
    }

    let boot_info_ptr = BOOTINFO_UVA as *const BootInfo;
    let boot_info = unsafe { BootInfo::from_ptr(boot_info_ptr.cast::<u8>()) };
    if boot_info.is_none() {
        serial_println!("[NET] BootInfo unavailable; halt");
        loop {
            wait(WaitSet::TIMER0);
        }
    }
    let boot_info = boot_info.unwrap();
    if let Err(err) = libos_common::fs::apply_bootinfo_mounts(boot_info) {
        serial_println!("[NET][FS] bootinfo mounts err={:?}", err);
    }

    loop {
        // NOTE: Kagiroi の現行カーネルでは handoff/yield_to がユーザコンテキストを
        // 保存せず、エントリから再開する可能性がある。NetworkOS は静的領域に状態を保持し、
        // 再入しても virtio 初期化を繰り返さないようにする。
        if cfg!(feature = "ipc-only-socket") {
            let (did_work, wake_pid, retry) = poll_offline(boot_info);
            if did_work {
                after_work(wake_pid);
            } else {
                idle_wait(retry);
            }
            continue;
        }
        if NET_INIT_DISABLED.load(Ordering::Acquire) && unsafe { NET.is_none() } {
            if !NET_INIT_DISABLED_LOGGED.swap(true, Ordering::Relaxed) {
                serial_println!("[NET] virtio-net init disabled; idling without retries");
            }
            let (did_work, wake_pid, retry) = poll_offline(boot_info);
            if did_work {
                after_work(wake_pid);
            } else {
                // No virtio-net device: park in the registered wait until a
                // socket request (or a held response's retry deadline).
                idle_wait(retry);
            }
            continue;
        }
        if unsafe { NET.is_none() } {
            match virtio::VirtioNet::new(boot_info) {
                Ok(net) => {
                    NET_INIT_DISABLED.store(false, Ordering::Release);
                    NET_INIT_DISABLED_LOGGED.store(false, Ordering::Relaxed);
                    serial_println!(
                        "[NET] virtio-net initialised mac={:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                        net.mac.0[0],
                        net.mac.0[1],
                        net.mac.0[2],
                        net.mac.0[3],
                        net.mac.0[4],
                        net.mac.0[5]
                    );
                    if BOOTCHK_LOGGED
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                    {
                        serial_println!(
                            "{}",
                            BootchkOk {
                                phase: "libos-early",
                                mask: abi::bootchk::BOOTCHK_MASK_RING
                                    | abi::bootchk::BOOTCHK_MASK_LIBOS
                            }
                        );
                    }
                    // 初回のみ、初期状態を 1 回観測しておく
                    unsafe {
                        NET.with_mut(|state| {
                            *state = Some(net);
                        });
                    }
                }
                Err(err) => {
                    if err == Error::NotFound {
                        if !NET_NOTFOUND_LOGGED.swap(true, Ordering::Relaxed) {
                            serial_println!(
                                "[NET] virtio-net not found; networking disabled (waiting)"
                            );
                        }
                        NET_INIT_DISABLED.store(true, Ordering::Release);
                        continue;
                    }
                    serial_println!("[NET] virtio-net init failed: {:?}", err);
                    wait(WaitSet::TIMER0);
                    continue;
                }
            }
        }

        let mut did_work = false;
        let mut wake_pid = None;
        unsafe {
            NET.with_mut(|state| {
                if let Some(net) = state.as_mut() {
                    did_work = net.poll();
                    wake_pid = net.take_wake_pid();
                    did_work |= poll_connections(net);
                    // Stage B4-2d: the readiness of every connection's
                    // sockets (datagram, TCP, loopback) with their bells.
                    did_work |= connection::sweep(net);
                    if connection::SUMMARY {
                        summarize(net);
                    }
                }
            });
        }
        let _ = crate::trace::publish_artifact_stream_tick();
        if !did_work {
            // IRQ + WaitSet sleep へ移行（spurious wakeup は許容）
            let (wait_hint, net_pending, interrupt_deadline) = unsafe {
                NET.with_mut(|state| {
                    state
                        .as_mut()
                        .map(|net| (net.wait_hint(), net.net_pending(), net.interrupt_wait_ms()))
                        .unwrap_or((WaitSet::TIMER0, false, None))
                })
            };
            if let Some(delay_ms) = interrupt_deadline {
                let _ = kagiroi_rt::wait::try_wait_completion_timeout(
                    WaitSet::IRQ_OTHER | WaitSet::IPC_STOR | WaitSet::TIMER0,
                    Some(delay_ms),
                );
            } else if net_pending {
                wait_nohang(WaitSet::TIMER0);
            } else if connection::SUMMARY {
                // Diagnostic: wake at least every two seconds to summarize.
                let _ = kagiroi_rt::wait::try_wait_completion_timeout(
                    wait_hint | WaitSet::TIMER0,
                    Some(2000),
                );
            } else {
                wait(wait_hint);
            }
            continue;
        }
        after_work(wake_pid);
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[alloc_error_handler]
fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
    runtime::handle_alloc_error(layout)
}

#[cfg(all(not(test), target_os = "none"))]
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[panic_handler]
fn panic_handler(info: &core::panic::PanicInfo) -> ! {
    runtime::handle_panic(info)
}
