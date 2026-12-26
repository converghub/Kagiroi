#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;
use core::ptr;

use libos_common::eventtx;
use libos_common::proc_ipc;
use linux_compat::{sys_exit, sys_write};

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

fn write_hex_u32(mut value: u32, out: &mut [u8; 8]) {
    let mut i = out.len();
    while i != 0 {
        i -= 1;
        let nibble = (value & 0xF) as u8;
        out[i] = if nibble < 10 {
            b'0' + nibble
        } else {
            b'a' + (nibble - 10)
        };
        value >>= 4;
    }
}

fn write_line_with_trace(line: &[u8], trace_tag: u32) {
    let mut line_len = line.len();
    if line_len != 0 && line[line_len - 1] == b'\n' {
        line_len -= 1;
    }
    if line_len != 0 {
        let _ = sys_write(1, line.as_ptr(), line_len);
    }
    let trace_prefix = b" trace=0x";
    let _ = sys_write(1, trace_prefix.as_ptr(), trace_prefix.len());
    let mut hex = [0u8; 8];
    write_hex_u32(trace_tag, &mut hex);
    let _ = sys_write(1, hex.as_ptr(), hex.len());
    let newline = b"\n";
    let _ = sys_write(1, newline.as_ptr(), newline.len());
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    let shared = unsafe { proc_ipc::shared_ptr() };
    let trace_meta =
        match unsafe { proc_ipc::read_trace_meta(shared as *const proc_ipc::ProcIpcSharedV1) } {
            Ok(meta) => meta,
            Err(_) => {
                write_line_with_trace(b"[proc-ipc] bad trace\n", 0);
                sys_exit(1);
            }
        };
    let trace_tag = trace_meta.trace_tag;
    let magic = unsafe { ptr::read_volatile(&(*shared).magic) };
    if magic != proc_ipc::PROC_IPC_MAGIC {
        write_line_with_trace(b"[proc-ipc] bad magic\n", trace_tag);
        sys_exit(1);
    }

    let version = unsafe { ptr::read_volatile(&(*shared).version) };
    if version != proc_ipc::PROC_IPC_VERSION_V1 {
        write_line_with_trace(b"[proc-ipc] bad version\n", trace_tag);
        sys_exit(1);
    }

    let req = trace_meta.request_token;
    let resp = req ^ proc_ipc::PROC_IPC_RESP_XOR;

    let reply_msg = b"pong";
    let reply_len = reply_msg.len().min(proc_ipc::PROC_IPC_REPLY_MAX);
    unsafe {
        ptr::write_volatile(&mut (*shared).response, resp);
        ptr::write_volatile(&mut (*shared).reply_len, reply_len as u32);
        ptr::copy_nonoverlapping(reply_msg.as_ptr(), (*shared).reply.as_mut_ptr(), reply_len);
        ptr::write_volatile(&mut (*shared).status, 1);
    }

    let cap =
        match unsafe { proc_ipc::read_doorbell_cap(shared as *const proc_ipc::ProcIpcSharedV1) } {
            Ok(cap) => cap,
            Err(_) => {
                write_line_with_trace(b"[proc-ipc] bad doorbell\n", trace_tag);
                sys_exit(1);
            }
        };
    let signal_ok = eventtx::event_signal(&cap).is_ok();
    let stats_line_ok = b"[PROC][IPC] doorbell signals=1 pending=0 tokens=0\n";
    let stats_line_err = b"[PROC][IPC] doorbell signals=0 pending=0 tokens=0\n";
    if signal_ok {
        write_line_with_trace(stats_line_ok, trace_tag);
    } else {
        write_line_with_trace(stats_line_err, trace_tag);
    }

    write_line_with_trace(b"[PROC][IPC] demo ok\n", trace_tag);
    sys_exit(0);
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}

#[cfg(target_arch = "wasm32")]
mod browser;
