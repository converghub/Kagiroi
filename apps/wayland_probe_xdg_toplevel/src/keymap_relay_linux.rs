//! Small Linux ABI adapter for the separately named enrolled relay image.
//! No received keymap FD enters DisplayOS; no generic syscall request exists.
use crate::keymap_relay_effect::{ContextV1, KeymapEffectsV1, OnceV1};
#[path = "keymap_relay_receive.rs"]
mod receive;
use libos_common::mac_graphics_keymap::{self as contract, RequestV1};

#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NRS: [usize; 10] = [198, 203, 209, 212, 211, 206, 279, 64, 25, 57];
#[cfg(target_arch = "x86_64")]
const NRS: [usize; 10] = [41, 42, 55, 47, 46, 44, 319, 1, 72, 3];
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_GETPID: usize = 172;
#[cfg(target_arch = "x86_64")]
const NR_GETPID: usize = 39;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_PPOLL: usize = 73;
#[cfg(target_arch = "x86_64")]
const NR_PPOLL: usize = 271;
const IO_WINDOW_NS: i64 = 5_000_000_000;
const MSG_NOSIGNAL: usize = 0x4000;
const MSG_CMSG_CLOEXEC: usize = 0x40000000;

#[repr(C)]
struct SockaddrUn {
    family: u16,
    path: [u8; 108],
}
#[repr(C)]
struct Iovec {
    base: u64,
    len: u64,
}
#[repr(C)]
struct MsgHdr {
    name: u64,
    name_len: u32,
    pad1: u32,
    iov: u64,
    iov_len: u64,
    control: u64,
    control_len: u64,
    flags: u32,
    pad2: u32,
}
#[repr(C)]
#[derive(Default)]
struct Ucred {
    pid: i32,
    uid: u32,
    gid: u32,
}
#[repr(C, align(8))]
struct Control([u8; 64]);
#[repr(C)]
struct PollFd {
    fd: i32,
    events: i16,
    revents: i16,
}
#[repr(C)]
struct Timespec {
    seconds: i64,
    nanoseconds: i64,
}

/// Startup/transport failures have a finite nonzero exit, never a fabricated
/// request-bound outcome. The parent must retain its exact process exit.
pub(crate) fn run() -> u32 {
    let helper = unsafe { call(NR_GETPID, [0; 6]) };
    if helper <= 0 || helper > u32::MAX as i64 || !contract::helper_pid_valid(helper as u32) {
        return 61;
    }
    let control = unsafe { call(NRS[0], [1, 1 | 0x800 | 0x80000, 0, 0, 0, 0]) };
    if control < 0 || control > i32::MAX as i64 {
        return 62;
    }
    let control = control as i32;
    let status = serve(control, helper as u32);
    let closed = raw_close(control);
    if closed != 0 {
        return 72;
    }
    status
}
fn serve(control: i32, helper_pid: u32) -> u32 {
    let mut addr = SockaddrUn {
        family: 1,
        path: [0; 108],
    };
    let path = contract::CONTROL_SOCKET_PATH.as_bytes();
    if path.len() >= addr.path.len() {
        return 63;
    }
    addr.path[..path.len()].copy_from_slice(path);
    let connected = unsafe {
        call(
            NRS[1],
            [
                control as usize,
                &addr as *const _ as usize,
                path.len() + 3,
                0,
                0,
                0,
            ],
        )
    };
    if connected != 0 {
        return 63;
    }
    let (peer, pid) = peer_pid(control);
    if peer != 0 || pid != 2 {
        return 64;
    }
    if !wait_once(control, 1) {
        return 65;
    }
    // One extra byte distinguishes an oversized stream record from an exact
    // request prefix. It is never interpreted or passed to the effect.
    let mut request_bytes = [0u8; RequestV1::BYTES + 1];
    let mut ancillary = Control([0; 64]);
    let iov = Iovec {
        base: request_bytes.as_mut_ptr() as u64,
        len: request_bytes.len() as u64,
    };
    let mut msg = MsgHdr {
        name: 0,
        name_len: 0,
        pad1: 0,
        iov: &iov as *const _ as u64,
        iov_len: 1,
        control: ancillary.0.as_mut_ptr() as u64,
        control_len: 64,
        flags: 0,
        pad2: 0,
    };
    let received = unsafe {
        call(
            NRS[3],
            [
                control as usize,
                &mut msg as *mut _ as usize,
                MSG_CMSG_CLOEXEC,
                0,
                0,
                0,
            ],
        )
    };
    let len = usize::try_from(msg.control_len).unwrap_or(usize::MAX);
    let rights = receive::parse_rights(msg.flags, &ancillary.0[..len.min(64)]);
    let received_len = usize::try_from(received)
        .unwrap_or(0)
        .min(request_bytes.len());
    let decoded = RequestV1::decode(&request_bytes[..received_len]);
    if received != RequestV1::BYTES as i64
        || len > 64
        || decoded.is_none()
        || rights.sole().is_none_or(|fd| fd == control)
    {
        let mut close_failed = false;
        for fd in rights.known() {
            if *fd != control && raw_close(*fd) != 0 {
                close_failed = true;
            }
        }
        return if close_failed { 74 } else { 66 };
    }
    let request = decoded.unwrap();
    let socket = rights.sole().unwrap();
    let mut effects = LinuxEffects;
    let outcome = match OnceV1::default().execute(
        &request,
        ContextV1 {
            helper_pid,
            control_peer_pid: pid,
            control_fd: control,
            socket_fd: socket,
        },
        &mut effects,
    ) {
        Ok(outcome) => outcome,
        Err(()) => {
            return if raw_close(socket) == 0 { 67 } else { 74 };
        }
    };
    if !wait_once(control, 4) {
        return 68;
    }
    let bytes = outcome.encode();
    let sent = unsafe {
        call(
            NRS[5],
            [
                control as usize,
                bytes.as_ptr() as usize,
                bytes.len(),
                MSG_NOSIGNAL,
                0,
                0,
            ],
        )
    };
    if sent != bytes.len() as i64 {
        return 69;
    }
    if outcome.success(&request, helper_pid) {
        0
    } else {
        70
    }
}
fn wait_once(fd: i32, event: i16) -> bool {
    let mut poll = PollFd {
        fd,
        events: event,
        revents: 0,
    };
    let timeout = Timespec {
        seconds: IO_WINDOW_NS / 1_000_000_000,
        nanoseconds: IO_WINDOW_NS % 1_000_000_000,
    };
    let result = unsafe {
        call(
            NR_PPOLL,
            [
                &mut poll as *mut _ as usize,
                1,
                &timeout as *const _ as usize,
                0,
                0,
                0,
            ],
        )
    };
    result == 1 && poll.revents & event != 0 && poll.revents & (8 | 16 | 32) == 0
}
fn peer_pid(fd: i32) -> (i64, u32) {
    let mut cred = Ucred::default();
    let mut size = core::mem::size_of::<Ucred>() as u32;
    let ret = unsafe {
        call(
            NRS[2],
            [
                fd as usize,
                1,
                17,
                &mut cred as *mut _ as usize,
                &mut size as *mut _ as usize,
                0,
            ],
        )
    };
    // Keep the actual raw status; the PID is unknown when size/identity is bad.
    let pid = if ret == 0 && size == 12 && cred.pid > 0 {
        cred.pid as u32
    } else {
        0
    };
    (ret, pid)
}
fn raw_close(fd: i32) -> i64 {
    unsafe { call(NRS[9], [fd as usize, 0, 0, 0, 0, 0]) }
}
struct LinuxEffects;
impl KeymapEffectsV1 for LinuxEffects {
    fn gtk_peer(&mut self, socket: i32) -> (i64, u32) {
        peer_pid(socket)
    }
    fn create_fixed_keymap(&mut self) -> i64 {
        let name = b"kagiroi-gtk-keymap-v1\0";
        unsafe { call(NRS[6], [name.as_ptr() as usize, 3, 0, 0, 0, 0]) }
    }
    fn write_fixed_keymap(&mut self, fd: i32) -> i64 {
        unsafe {
            call(
                NRS[7],
                [
                    fd as usize,
                    contract::US_KEYMAP.as_ptr() as usize,
                    contract::US_KEYMAP.len(),
                    0,
                    0,
                    0,
                ],
            )
        }
    }
    fn add_fixed_seals(&mut self, fd: i32) -> i64 {
        unsafe {
            call(
                NRS[8],
                [fd as usize, 1033, contract::KEYMAP_SEALS as usize, 0, 0, 0],
            )
        }
    }
    fn get_seals(&mut self, fd: i32) -> i64 {
        unsafe { call(NRS[8], [fd as usize, 1034, 0, 0, 0, 0]) }
    }
    fn send_keymap(&mut self, socket: i32, fd: i32, packet: &[u8; 16]) -> i64 {
        let iov = Iovec {
            base: packet.as_ptr() as u64,
            len: 16,
        };
        let mut c = Control([0; 64]);
        c.0[..8].copy_from_slice(&20u64.to_le_bytes());
        c.0[8..12].copy_from_slice(&1i32.to_le_bytes());
        c.0[12..16].copy_from_slice(&1i32.to_le_bytes());
        c.0[16..20].copy_from_slice(&fd.to_le_bytes());
        let msg = MsgHdr {
            name: 0,
            name_len: 0,
            pad1: 0,
            iov: &iov as *const _ as u64,
            iov_len: 1,
            control: c.0.as_mut_ptr() as u64,
            control_len: 24,
            flags: 0,
            pad2: 0,
        };
        unsafe {
            call(
                NRS[4],
                [
                    socket as usize,
                    &msg as *const _ as usize,
                    MSG_NOSIGNAL,
                    0,
                    0,
                    0,
                ],
            )
        }
    }
    fn close_sender(&mut self, fd: i32) -> i64 {
        raw_close(fd)
    }
}

#[cfg(target_arch = "wasm32")]
unsafe fn call(nr: usize, a: [usize; 6]) -> i64 {
    unsafe { crate::wasm_linux::raw_syscall6(nr, a[0], a[1], a[2], a[3], a[4], a[5]) as i64 }
}
#[cfg(target_arch = "aarch64")]
unsafe fn call(nr: usize, a: [usize; 6]) -> i64 {
    let result: isize;
    unsafe {
        core::arch::asm!("svc 0",in("x8")nr,inlateout("x0")a[0]=>result,
        in("x1")a[1],in("x2")a[2],in("x3")a[3],in("x4")a[4],in("x5")a[5],clobber_abi("C"),options(nostack));
    }
    result as i64
}
#[cfg(target_arch = "x86_64")]
unsafe fn call(nr: usize, a: [usize; 6]) -> i64 {
    let result: isize;
    unsafe {
        core::arch::asm!("syscall",inlateout("rax")nr=>result,in("rdi")a[0],in("rsi")a[1],in("rdx")a[2],
        in("r10")a[3],in("r8")a[4],in("r9")a[5],lateout("rcx")_,lateout("r11")_,options(nostack));
    }
    result as i64
}
