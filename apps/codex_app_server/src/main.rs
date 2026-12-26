#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use codex_app_server::{configured_port, handle_codex_app_server_request};
use libos_common::Error;
use libos_common::bootinfo::BootInfo;
use libos_common::task::WaitSet;
use linux_compat::net_socket::{
    NetSockRingSnapshotV1, debug_client_req_snapshot_v1, debug_client_resp_snapshot_v1,
    init_client_v1_from_bootinfo, reset_client_state_v1, resp_doorbell_event_id_v1, udp_bind_v1,
    udp_recv_v1, udp_send_v1,
};
use linux_compat::{sys_exit, sys_getpid, sys_route_set, sys_write, wait};

#[cfg(all(not(test), target_os = "none"))]
struct NoAlloc;

#[cfg(all(not(test), target_os = "none"))]
unsafe impl GlobalAlloc for NoAlloc {
    unsafe fn alloc(&self, _layout: Layout) -> *mut u8 {
        core::ptr::null_mut()
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: Layout) {}
}

#[cfg(all(not(test), target_os = "none"))]
#[global_allocator]
static GLOBAL: NoAlloc = NoAlloc;

const V1_SLOT_INDEX: usize = 1;

fn codex_app_server_net_ns() -> u32 {
    option_env!("CODEX_APP_SERVER_NET_NS")
        .and_then(|raw| raw.parse::<u32>().ok())
        .unwrap_or(0)
}

#[inline(always)]
fn write_line(s: &str) {
    let _ = sys_write(1, s.as_ptr(), s.len());
}

fn write_u64_dec(mut n: u64, out: &mut [u8]) -> usize {
    if out.is_empty() {
        return 0;
    }
    if n == 0 {
        out[0] = b'0';
        return 1;
    }
    let mut tmp = [0u8; 20];
    let mut len = 0usize;
    while n != 0 && len < tmp.len() {
        let digit = (n % 10) as u8;
        tmp[len] = b'0' + digit;
        len += 1;
        n /= 10;
    }
    let mut wrote = 0usize;
    while wrote < len && wrote < out.len() {
        out[wrote] = tmp[len - 1 - wrote];
        wrote += 1;
    }
    wrote
}

fn append_bytes(buf: &mut [u8], idx: &mut usize, bytes: &[u8]) {
    if *idx >= buf.len() {
        return;
    }
    let cap = buf.len() - *idx;
    let copy_len = core::cmp::min(cap, bytes.len());
    buf[*idx..*idx + copy_len].copy_from_slice(&bytes[..copy_len]);
    *idx += copy_len;
}

fn append_u64(buf: &mut [u8], idx: &mut usize, value: u64) {
    if *idx >= buf.len() {
        return;
    }
    let wrote = write_u64_dec(value, &mut buf[*idx..]);
    *idx = (*idx + wrote).min(buf.len());
}

fn log_snapshot(tag: &[u8], snap: NetSockRingSnapshotV1) {
    let mut buf = [0u8; 196];
    let mut idx = 0usize;
    append_bytes(&mut buf, &mut idx, tag);
    append_bytes(&mut buf, &mut idx, b" slot=");
    append_u64(&mut buf, &mut idx, snap.slot as u64);
    append_bytes(&mut buf, &mut idx, b" client_pid=");
    append_u64(&mut buf, &mut idx, snap.client_pid as u64);
    append_bytes(&mut buf, &mut idx, b" head=");
    append_u64(&mut buf, &mut idx, snap.head as u64);
    append_bytes(&mut buf, &mut idx, b" tail=");
    append_u64(&mut buf, &mut idx, snap.tail as u64);
    append_bytes(&mut buf, &mut idx, b" cap=");
    append_u64(&mut buf, &mut idx, snap.capacity as u64);
    append_bytes(&mut buf, &mut idx, b" head_status=");
    append_u64(&mut buf, &mut idx, snap.head_status as u64);
    append_bytes(&mut buf, &mut idx, b" tail_status=");
    append_u64(&mut buf, &mut idx, snap.tail_status as u64);
    append_bytes(&mut buf, &mut idx, b" pending_kind=");
    append_u64(&mut buf, &mut idx, snap.pending_kind as u64);
    append_bytes(&mut buf, &mut idx, b" pending_req_id=");
    append_u64(&mut buf, &mut idx, snap.pending_req_id);
    append_bytes(&mut buf, &mut idx, b"\n");
    let _ = sys_write(1, buf.as_ptr(), idx);
}

fn bind_socket(port: u16) -> u32 {
    let mut bind_log_count: u32 = 0;
    loop {
        match udp_bind_v1(port) {
            Ok(sock) => return sock,
            Err(Error::WouldBlock) => {
                bind_log_count = bind_log_count.wrapping_add(1);
                if bind_log_count <= 8 || (bind_log_count & (bind_log_count - 1)) == 0 {
                    if let Ok(snap) = debug_client_req_snapshot_v1() {
                        log_snapshot(b"[CODEX_APP_SERVER] bind wait req", snap);
                    }
                    if let Ok(snap) = debug_client_resp_snapshot_v1() {
                        log_snapshot(b"[CODEX_APP_SERVER] bind wait resp", snap);
                    }
                }
                wait_for_network_progress();
            }
            Err(Error::NotFound) => {
                // NotFound is not backpressure. It means the identity-bound
                // request lane no longer exists, so retrying it could never
                // produce a valid socket generation.
                write_line("[CODEX_APP_SERVER] bind lane invalidated\n");
                sys_exit(1);
            }
            Err(_) => {
                write_line("[CODEX_APP_SERVER] bind failed\n");
                sys_exit(1);
            }
        }
    }
}

fn init_net_client(boot_info: *const BootInfo, pid: u32, net_ns: u32) -> Result<(), Error> {
    if boot_info.is_null() {
        return Err(Error::InvalidArgument);
    }
    init_client_v1_from_bootinfo(boot_info, V1_SLOT_INDEX, pid, net_ns)
}

#[inline(always)]
fn wait_for_network_progress() {
    wait(WaitSet::IPC_STOR | WaitSet::TIMER0);
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

/// # Safety
/// `boot` is null or points to the `BootInfo` the spawner mapped for this process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start(boot: *const u8) -> ! {
    let _ = sys_route_set(0);
    write_line("[CODEX_APP_SERVER] start\n");
    let boot_info = unsafe { BootInfo::from_ptr(boot) }
        .filter(|boot_info| boot_info.is_valid_tlv())
        .map(|boot_info| boot_info as *const BootInfo)
        .unwrap_or(core::ptr::null());
    let pid = match sys_getpid() {
        Ok(pid) if pid != 0 => pid,
        _ => {
            write_line("[CODEX_APP_SERVER] caller identity unavailable\n");
            sys_exit(1);
        }
    };
    let net_ns = codex_app_server_net_ns();
    reset_client_state_v1();
    if init_net_client(boot_info, pid, net_ns).is_err() {
        write_line("[CODEX_APP_SERVER] net ring unavailable\n");
        sys_exit(1);
    }
    if resp_doorbell_event_id_v1() != 0 {
        write_line("[CODEX_APP_SERVER] doorbell ready\n");
    } else {
        write_line("[CODEX_APP_SERVER] doorbell disabled\n");
    }

    let port = configured_port();
    let sock = bind_socket(port);
    write_line("[CODEX_APP_SERVER] health endpoint armed\n");

    let mut request = [0u8; 1024];
    let mut response = [0u8; 1024];
    let mut src_ip = [0u8; 4];
    let mut src_port: u16 = 0;
    loop {
        match udp_recv_v1(sock, &mut request, &mut src_ip, &mut src_port) {
            Ok(n) => {
                let meta = handle_codex_app_server_request(&request[..n], &mut response);
                if !meta.response_complete {
                    write_line("[CODEX_APP_SERVER] response buffer insufficient\n");
                    sys_exit(1);
                }
                loop {
                    match udp_send_v1(sock, src_ip, src_port, &response[..meta.len]) {
                        Ok(()) => break,
                        Err(Error::WouldBlock) => wait_for_network_progress(),
                        Err(Error::NotFound) => {
                            // The socket/response-lane generation was
                            // invalidated after bind. Retrying this stale
                            // identity forever would lose the response
                            // transaction and its exact request identity.
                            write_line("[CODEX_APP_SERVER] response lane invalidated\n");
                            sys_exit(1);
                        }
                        Err(_) => {
                            // A response is part of the request transaction.  There is no
                            // identity-bound pending-response queue in this process, so a hard
                            // send error cannot be reclassified as deferred without losing the
                            // response (and could otherwise acknowledge a request without its
                            // reply ever becoming observable). Fail closed before committing
                            // any request-side terminal transition.
                            write_line("[CODEX_APP_SERVER] response send failed\n");
                            sys_exit(1);
                        }
                    }
                }
            }
            Err(Error::WouldBlock) => wait_for_network_progress(),
            Err(Error::NotFound) => {
                write_line("[CODEX_APP_SERVER] receive lane invalidated\n");
                sys_exit(1);
            }
            Err(_) => {
                write_line("[CODEX_APP_SERVER] receive failed\n");
                sys_exit(1);
            }
        }
    }
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
