#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;

use libos_common::Error;
use libos_common::bootinfo::BootInfo;
use libos_common::task::WaitSet;
use linux_compat::net_socket::{
    NetSockRingSnapshotV1, debug_client_req_snapshot_v1, debug_client_resp_snapshot_v1,
    init_client_v1_from_bootinfo, resp_doorbell_event_id_v1, udp_bind_v1, udp_recv_v1, udp_send_v1,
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
const EXPECT_PAYLOAD: Option<&'static str> = option_env!("NET_SOCKET_V1_DEMO_EXPECT");
fn demo_net_ns() -> u32 {
    option_env!("NET_SOCKET_V1_DEMO_NET_NS")
        .and_then(|raw| raw.parse::<u32>().ok())
        .unwrap_or(0)
}
fn demo_port() -> u16 {
    option_env!("NET_SOCKET_V1_DEMO_PORT")
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|p| *p != 0)
        .unwrap_or(10002)
}
#[inline(always)]
fn write_line(s: &str) {
    let _ = sys_write(1, s.as_ptr(), s.len());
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
                        log_snapshot(b"[NET][sock] v1 bind WB(app:req)", snap);
                    }
                    if let Ok(snap) = debug_client_resp_snapshot_v1() {
                        log_snapshot(b"[NET][sock] v1 bind WB(app:resp)", snap);
                    }
                }
                drive_networkos_once();
            }
            Err(_) => {
                write_line("[NET] udp socket v1 demo bind failed client=app\n");
                sys_exit(1);
            }
        }
    }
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

fn log_u16(tag: &[u8], value: u16) {
    let mut buf = [0u8; 64];
    let mut idx = 0usize;
    append_bytes(&mut buf, &mut idx, tag);
    append_u64(&mut buf, &mut idx, value as u64);
    append_bytes(&mut buf, &mut idx, b"\n");
    let _ = sys_write(1, buf.as_ptr(), idx);
}

fn log_u32(tag: &[u8], value: u32) {
    let mut buf = [0u8; 64];
    let mut idx = 0usize;
    append_bytes(&mut buf, &mut idx, tag);
    append_u64(&mut buf, &mut idx, value as u64);
    append_bytes(&mut buf, &mut idx, b"\n");
    let _ = sys_write(1, buf.as_ptr(), idx);
}

#[inline(always)]
fn drive_networkos_once() {
    wait(WaitSet::IPC_STOR | WaitSet::TIMER0);
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

/// # Safety
/// `boot` is null or points to the `BootInfo` the spawner mapped for this process.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _start(boot: *const u8) -> ! {
    let _ = sys_route_set(0);
    let boot_info =
        match unsafe { BootInfo::from_ptr(boot) }.filter(|boot_info| boot_info.is_valid_tlv()) {
            Some(boot_info) => boot_info as *const BootInfo,
            None => {
                write_line("[NET] udp socket v1 demo invalid BootInfo\n");
                sys_exit(1);
            }
        };
    let port = demo_port();
    write_line("[NET] udp socket v1 demo start client=app\n");
    log_u16(b"[NET] udp socket v1 demo port=", port);
    let net_ns = demo_net_ns();
    log_u32(b"[NET] udp socket v1 demo net_ns=", net_ns);

    // Best-effort: attempt to publish doorbell even for non-principal processes.
    // Influence denies will fall back to polling (fail-closed).
    let pid = match sys_getpid() {
        Ok(pid) if pid != 0 => pid,
        _ => {
            write_line("[NET] udp socket v1 demo caller identity unavailable\n");
            sys_exit(1);
        }
    };
    log_u32(b"[NET] udp socket v1 demo pid=", pid);
    if init_client_v1_from_bootinfo(boot_info, V1_SLOT_INDEX, pid, net_ns).is_err() {
        write_line("[NET] udp socket v1 demo exact client init failed\n");
        sys_exit(1);
    }
    let event_id = resp_doorbell_event_id_v1();
    if event_id != 0 {
        write_line("[NET] udp socket v1 demo doorbell ready client=app\n");
    } else {
        write_line("[NET] udp socket v1 demo doorbell disabled client=app\n");
    }

    let sock = bind_socket(port);

    write_line("[NET] udp socket v1 demo armed client=app\n");
    write_line("[NET] udp socket v1 demo recv enter client=app\n");

    let mut buf = [0u8; 512];
    let mut src_ip = [0u8; 4];
    let mut src_port: u16 = 0;
    let mut recv_skip_count: u32 = 0;
    let mut recv_wb_count: u32 = 0;
    let mut recv_call_count: u32 = 0;

    let n = loop {
        recv_call_count = recv_call_count.wrapping_add(1);
        let log_call = recv_call_count <= 4 || (recv_call_count & (recv_call_count - 1)) == 0;
        if log_call {
            log_u32(b"[NET] udp socket v1 demo recv call=", recv_call_count);
        }
        match udp_recv_v1(sock, &mut buf, &mut src_ip, &mut src_port) {
            Ok(n) => {
                if log_call {
                    log_u16(b"[NET] udp socket v1 demo recv ok len=", n as u16);
                }
                if let Some(expected) = EXPECT_PAYLOAD {
                    let expected_bytes = expected.as_bytes();
                    if n != expected_bytes.len() || &buf[..n] != expected_bytes {
                        recv_skip_count = recv_skip_count.wrapping_add(1);
                        if recv_skip_count <= 4 || (recv_skip_count & (recv_skip_count - 1)) == 0 {
                            log_u16(b"[NET] udp socket v1 demo skip payload len=", n as u16);
                            log_u16(
                                b"[NET] udp socket v1 demo expect len=",
                                expected_bytes.len() as u16,
                            );
                        }
                        drive_networkos_once();
                        continue;
                    }
                }
                break n;
            }
            Err(Error::WouldBlock) => {
                recv_wb_count = recv_wb_count.wrapping_add(1);
                if recv_wb_count <= 4 || (recv_wb_count & (recv_wb_count - 1)) == 0 {
                    log_u32(b"[NET] udp socket v1 demo recv wb count=", recv_wb_count);
                }
                if recv_wb_count <= 4 || (recv_wb_count & (recv_wb_count - 1)) == 0 {
                    if let Ok(snap) = debug_client_req_snapshot_v1() {
                        log_snapshot(b"[NET][sock] v1 recv WB(app:req)", snap);
                    }
                    if let Ok(snap) = debug_client_resp_snapshot_v1() {
                        log_snapshot(b"[NET][sock] v1 recv WB(app:resp)", snap);
                    }
                }
                if recv_wb_count >= 256 && (recv_wb_count & (recv_wb_count - 1)) == 0 {
                    write_line("[NET] udp socket v1 demo receive progress timeout\n");
                    sys_exit(1);
                }
                drive_networkos_once();
            }
            Err(_) => {
                write_line("[NET] udp socket v1 demo receive failed client=app\n");
                sys_exit(1);
            }
        }
    };

    loop {
        match udp_send_v1(sock, src_ip, src_port, &buf[..n]) {
            Ok(()) => break,
            Err(Error::WouldBlock) => {
                drive_networkos_once();
            }
            Err(_) => {
                write_line("[NET] udp socket v1 demo send failed client=app\n");
                sys_exit(1);
            }
        }
    }

    write_line("[NET] udp socket v1 demo ok client=app\n");
    sys_exit(0);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
