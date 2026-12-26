#![cfg_attr(all(not(test), target_os = "none"), no_std)]
#![cfg_attr(all(not(test), target_os = "none"), no_main)]

#[cfg(all(not(test), target_os = "none"))]
use core::alloc::{GlobalAlloc, Layout};
#[cfg(any(target_arch = "aarch64", target_arch = "x86_64"))]
use core::arch::asm;
#[cfg(all(not(test), target_os = "none"))]
use core::panic::PanicInfo;
use libos_common::ipc::shared_channel::{
    DoorbellV1, SharedChannelV1, WAYLAND_CHANNEL_CHILD_UVA_V1, WAYLAND_CHANNEL_POOL_PAGE_V1,
    WAYLAND_CHANNEL_RECORD_POOL_V1,
};
use libos_common::ipc::shared_ring::SharedRingCapRecordV1;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
use linux_compat::wayland_channel_mapped as channel_mapped;
use linux_compat::{Error, sys_exit, sys_write};

// Experimental Wayland channel (`WAYLAND_SESSION_FLAG_CHANNEL_V1`): when the
// creator mapped the channel at the fixed address, this probe talks to the
// compositor through its shared rings and draws into its pool page; AF_UNIX
// is not opened. These descriptor values stand for the channel and its pool.
const CHANNEL_FD: i32 = -2;
const CHANNEL_POOL_FD: i32 = -3;

/// The compositor polls the rings every pass; this side needs no doorbell.
struct NoDoorbell;

impl DoorbellV1 for NoDoorbell {
    fn ring(&self) -> libos_common::Result<()> {
        Ok(())
    }
}

struct ChannelCell(core::cell::UnsafeCell<Option<SharedChannelV1<NoDoorbell>>>);

// SAFETY: the probe runs on one thread.
unsafe impl Sync for ChannelCell {}

static CHANNEL: ChannelCell = ChannelCell(core::cell::UnsafeCell::new(None));

fn channel() -> Option<&'static SharedChannelV1<NoDoorbell>> {
    unsafe { (*CHANNEL.0.get()).as_ref() }
}

fn attach_channel() -> Result<i32, Error> {
    let attached = unsafe { SharedChannelV1::attach_child_wayland_v1(NoDoorbell) }
        .map_err(|_| Error::IOError)?;
    unsafe { *CHANNEL.0.get() = Some(attached) };
    Ok(CHANNEL_FD)
}

fn channel_io<T>(result: libos_common::Result<T>) -> Result<T, Error> {
    result.map_err(|error| match error {
        libos_common::Error::WouldBlock => Error::WouldBlock,
        libos_common::Error::InvalidArgument => Error::InvalidArgument,
        _ => Error::IOError,
    })
}

const WAYLAND_SOCKET_PATH: &str = "/run/user/0/wayland-0";

const OBJ_DISPLAY: u32 = 1;
const OBJ_REGISTRY: u32 = 2;
const OBJ_COMPOSITOR: u32 = 3;
const OBJ_SURFACE: u32 = 4;
const OBJ_XDG_WM_BASE: u32 = 5;
const OBJ_XDG_SURFACE: u32 = 6;
const OBJ_XDG_TOPLEVEL: u32 = 7;
const OBJ_SHM: u32 = 8;
const OBJ_SHM_POOL: u32 = 9;
const OBJ_BUFFER: u32 = 10;
const OBJ_FRAME_CALLBACK: u32 = 11;
const SEAT: u32 = 12;
const POINTER: u32 = 13;
const CURSOR_SURFACE: u32 = 14;
const CURSOR_BUFFER: u32 = 15;
const CURSOR_FRAME: u32 = 16;
const WL_SURFACE_FRAME: u16 = 3;

const WL_DISPLAY_GET_REGISTRY: u16 = 1;
const WL_REGISTRY_BIND: u16 = 0;
const WL_REGISTRY_EVT_GLOBAL: u16 = 0;
const WL_COMPOSITOR_CREATE_SURFACE: u16 = 0;
const WL_SURFACE_ATTACH: u16 = 1;
const WL_SURFACE_COMMIT: u16 = 6;
const WL_SHM_CREATE_POOL: u16 = 0;
const WL_SHM_POOL_CREATE_BUFFER: u16 = 0;
const WL_SHM_FORMAT_XRGB8888: u32 = 1;
const XDG_WM_BASE_GET_XDG_SURFACE: u16 = 2;
const XDG_WM_BASE_EVT_PING: u16 = 0;
const XDG_SURFACE_GET_TOPLEVEL: u16 = 1;
const XDG_SURFACE_ACK_CONFIGURE: u16 = 4;
const XDG_SURFACE_EVT_CONFIGURE: u16 = 0;

const IFACE_WL_COMPOSITOR: &str = "wl_compositor";
const IFACE_WL_SHM: &str = "wl_shm";
const IFACE_XDG_WM_BASE: &str = "xdg_wm_base";

const SHM_WIDTH: usize = 32;
const SHM_HEIGHT: usize = 32;
const SHM_STRIDE: usize = SHM_WIDTH * 4;
const SHM_SIZE: usize = SHM_STRIDE * SHM_HEIGHT;

#[derive(Clone, Copy)]
#[repr(i32)]
enum ProbeFailure {
    SocketCreate = 11,
    Connect = 12,
    RegistrySend = 13,
    RegistryGlobals = 14,
    CompositorBind = 15,
    Shm = 16,
    SurfaceCreate = 17,
    SurfaceCommit = 18,
    XdgBind = 19,
    Configure = 20,
    CommitAfterConfigure = 21,
}

const SOCKET_IO_TIMEOUT_MS: u64 = 30_000;
const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLL_FAILURE: i16 = 0x0008 | 0x0010 | 0x0020;
const EINTR: isize = 4;

#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_PPOLL: usize = 73;
#[cfg(target_arch = "x86_64")]
const NR_PPOLL: usize = 271;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_CLOCK_GETTIME: usize = 113;
#[cfg(target_arch = "x86_64")]
const NR_CLOCK_GETTIME: usize = 228;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LinuxTimespec {
    seconds: i64,
    nanoseconds: i64,
}

#[repr(C)]
struct LinuxPollFd {
    fd: i32,
    events: i16,
    revents: i16,
}

const AF_UNIX: i32 = 1;
const SOCK_STREAM: i32 = 1;
const SOCK_NONBLOCK: i32 = 0x0000_0800;
const SOCK_CLOEXEC: i32 = 0x0008_0000;
const SOL_SOCKET: i32 = 1;
const SCM_RIGHTS: i32 = 1;
const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const MAP_SHARED: usize = 1;
const EACCES: usize = 13;
const EAGAIN: usize = 11;
const EINVAL: usize = 22;
const ENOENT: usize = 2;

#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_CLOSE: usize = 57;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_SOCKET: usize = 198;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_CONNECT: usize = 203;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_SENDTO: usize = 206;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_SENDMSG: usize = 211;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_RECVFROM: usize = 207;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_FTRUNCATE: usize = 46;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_MMAP: usize = 222;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
const NR_MEMFD_CREATE: usize = 279;

#[cfg(target_arch = "x86_64")]
const NR_CLOSE: usize = 3;
#[cfg(target_arch = "x86_64")]
const NR_SOCKET: usize = 41;
#[cfg(target_arch = "x86_64")]
const NR_CONNECT: usize = 42;
#[cfg(target_arch = "x86_64")]
const NR_SENDTO: usize = 44;
#[cfg(target_arch = "x86_64")]
const NR_SENDMSG: usize = 46;
#[cfg(target_arch = "x86_64")]
const NR_RECVFROM: usize = 45;
#[cfg(target_arch = "x86_64")]
const NR_FTRUNCATE: usize = 77;
#[cfg(target_arch = "x86_64")]
const NR_MMAP: usize = 9;
#[cfg(target_arch = "x86_64")]
const NR_MEMFD_CREATE: usize = 319;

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

#[derive(Clone, Copy, Default)]
struct ProbeState {
    compositor_name: u32,
    compositor_version: u32,
    shm_name: u32,
    shm_version: u32,
    xdg_name: u32,
    xdg_version: u32,
    xdg_ping_seen: bool,
    configure_seen: bool,
    commit_after_configure_sent: bool,
    frame_done: bool,
    seat_name: u32,
    cursor_sent: bool,
    cursor_done: bool,
    configure_serial: u32,
}

struct MsgBuf {
    bytes: [u8; 256],
    len: usize,
}

impl MsgBuf {
    fn new(object_id: u32, opcode: u16) -> Self {
        let mut this = Self {
            bytes: [0; 256],
            len: 0,
        };
        this.push_u32(object_id);
        this.push_u32(opcode as u32);
        this
    }

    fn push_u32(&mut self, value: u32) {
        self.push_bytes(&value.to_le_bytes());
    }

    fn push_string(&mut self, value: &str) {
        let len = value.len().saturating_add(1);
        self.push_u32(len as u32);
        self.push_bytes(value.as_bytes());
        self.push_u8(0);
        while (self.len & 3) != 0 {
            self.push_u8(0);
        }
    }

    fn push_u8(&mut self, value: u8) {
        if self.len < self.bytes.len() {
            self.bytes[self.len] = value;
            self.len += 1;
        }
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.push_u8(*byte);
        }
    }

    fn finish(mut self) -> Self {
        let szop = ((self.len as u32) << 16) | (self.opcode() as u32);
        self.bytes[4..8].copy_from_slice(&szop.to_le_bytes());
        self
    }

    fn opcode(&self) -> u16 {
        u32::from_le_bytes([self.bytes[4], self.bytes[5], self.bytes[6], self.bytes[7]]) as u16
    }

    fn as_slice(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

struct RecvBuf {
    bytes: [u8; 4096],
    len: usize,
}

#[repr(C)]
struct LinuxSockaddrUn {
    sun_family: u16,
    sun_path: [u8; 108],
}

#[repr(C)]
struct LinuxIovec {
    iov_base: u64,
    iov_len: u64,
}

#[repr(C)]
struct LinuxMsghdr {
    msg_name: u64,
    msg_namelen: u32,
    __pad1: u32,
    msg_iov: u64,
    msg_iovlen: u64,
    msg_control: u64,
    msg_controllen: u64,
    msg_flags: u32,
    __pad2: u32,
}

#[repr(C)]
struct LinuxCmsghdr {
    cmsg_len: usize,
    cmsg_level: i32,
    cmsg_type: i32,
}

impl RecvBuf {
    fn new() -> Self {
        Self {
            bytes: [0; 4096],
            len: 0,
        }
    }

    fn append(&mut self, chunk: &[u8]) -> Result<(), Error> {
        let available = self.bytes.len().saturating_sub(self.len);
        if chunk.len() > available {
            return Err(Error::IOError);
        }
        self.bytes[self.len..self.len + chunk.len()].copy_from_slice(chunk);
        self.len += chunk.len();
        Ok(())
    }

    fn consume(&mut self, count: usize) {
        if count == 0 {
            return;
        }
        if count >= self.len {
            self.len = 0;
            return;
        }
        self.bytes.copy_within(count..self.len, 0);
        self.len -= count;
    }
}

#[cfg(all(not(test), not(target_os = "none")))]
fn main() {}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
#[unsafe(no_mangle)]
#[unsafe(naked)]
pub unsafe extern "C" fn _start() -> ! {
    core::arch::naked_asm!("mov x0, sp", "b {start}", start = sym start_from_stack);
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
extern "C" fn start_from_stack(stack: *const usize) -> ! {
    // The Linux loader puts argc followed by argv at the initial SP.
    let socket = unsafe { stack.read() } == 1 && {
        let arg = unsafe { stack.add(1).read() } as *const u8;
        !arg.is_null()
            && b"--socket\0"
                .iter()
                .enumerate()
                .all(|(i, byte)| unsafe { arg.add(i).read() } == *byte)
    };
    start_probe(!socket && channel_mapped())
}

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
#[unsafe(no_mangle)]
pub extern "C" fn _start(_boot: *const u8) -> ! {
    // The launcher only maps this channel for freestanding AArch64.
    start_probe(false)
}

fn start_probe(use_channel: bool) -> ! {
    match run_probe(use_channel) {
        Ok(()) => finish_probe(0),
        Err(reason) => finish_probe(reason as i32),
    }
}

fn finish_probe(status: i32) -> ! {
    if status == 0 {
        write_line(b"KAGIROI_WL_PROBE_EXIT status=0\n");
    }
    // run_probe has closed its descriptors; retain the real terminal outcome
    // instead of keeping a completed diagnostic process alive indefinitely.
    sys_exit(status)
}

fn run_probe(use_channel: bool) -> Result<(), ProbeFailure> {
    let fd = if use_channel {
        let fd = attach_channel().map_err(|_| ProbeFailure::Connect)?;
        write_line(b"KAGIROI_WL_CHANNEL_OK\n");
        fd
    } else {
        let fd = raw_socket_stream(true, true).map_err(|_| ProbeFailure::SocketCreate)?;
        raw_connect(fd, WAYLAND_SOCKET_PATH).map_err(|_| ProbeFailure::Connect)?;
        write_line(b"KAGIROI_WL_CONNECT_OK\n");
        fd
    };

    send_msg(fd, msg_get_registry()).map_err(|_| ProbeFailure::RegistrySend)?;
    write_line(b"KAGIROI_WL_REGISTRY_OK\n");

    let mut state = ProbeState::default();
    let mut recv = RecvBuf::new();
    wait_until(fd, &mut recv, &mut state, |state| {
        state.compositor_name != 0 && state.xdg_name != 0 && state.shm_name != 0
    })
    .map_err(|_| ProbeFailure::RegistryGlobals)?;

    send_msg(
        fd,
        msg_bind(
            state.compositor_name,
            IFACE_WL_COMPOSITOR,
            state.compositor_version.clamp(1, 4),
            OBJ_COMPOSITOR,
        ),
    )
    .map_err(|_| ProbeFailure::CompositorBind)?;
    write_line(b"KAGIROI_WL_COMPOSITOR_BOUND\n");

    let shm_fd = prepare_shm_buffer(fd, &state).map_err(|_| ProbeFailure::Shm)?;
    if state.seat_name != 0 && !cfg!(target_arch = "wasm32") {
        send_msg(fd, msg_bind(state.seat_name, "wl_seat", 1, SEAT))
            .map_err(|_| ProbeFailure::Shm)?;
        let mut p = MsgBuf::new(SEAT, 0);
        p.push_u32(POINTER);
        send_msg(fd, p.finish()).map_err(|_| ProbeFailure::Shm)?;
    }

    send_msg(fd, msg_create_surface()).map_err(|_| ProbeFailure::SurfaceCreate)?;
    write_line(b"KAGIROI_WL_SURFACE_CREATED\n");

    send_msg(fd, msg_surface_commit()).map_err(|_| ProbeFailure::SurfaceCommit)?;
    write_line(b"KAGIROI_WL_SURFACE_COMMIT_OK\n");

    send_msg(
        fd,
        msg_bind(
            state.xdg_name,
            IFACE_XDG_WM_BASE,
            state.xdg_version.clamp(1, 7),
            OBJ_XDG_WM_BASE,
        ),
    )
    .map_err(|_| ProbeFailure::XdgBind)?;
    send_msg(fd, msg_get_xdg_surface()).map_err(|_| ProbeFailure::XdgBind)?;
    send_msg(fd, msg_get_toplevel()).map_err(|_| ProbeFailure::XdgBind)?;
    send_msg(fd, msg_surface_commit()).map_err(|_| ProbeFailure::XdgBind)?;

    wait_until(fd, &mut recv, &mut state, |state| state.configure_seen)
        .map_err(|_| ProbeFailure::Configure)?;

    if !state.commit_after_configure_sent {
        send_msg(
            fd,
            msg_ack_configure_attach_and_surface_commit(state.configure_serial),
        )
        .map_err(|_| ProbeFailure::CommitAfterConfigure)?;
        write_line(b"KAGIROI_WL_COMMIT_AFTER_CONFIGURE_OK\n");
    }
    // Keep the committed wl_shm buffer alive until the compositor permits
    // another frame. The existing socket deadline bounds a missing callback.
    if !cfg!(target_arch = "wasm32") {
        wait_until(fd, &mut recv, &mut state, |state| state.frame_done)
            .map_err(|_| ProbeFailure::CommitAfterConfigure)?;
    }
    if state.cursor_sent && !state.cursor_done {
        wait_until(fd, &mut recv, &mut state, |s| s.cursor_done)
            .map_err(|_| ProbeFailure::CommitAfterConfigure)?;
    }
    write_line(b"KAGIROI_WL_XDG_TOPLEVEL_OK\n");

    let _ = raw_close(shm_fd);
    let _ = raw_close(fd);
    Ok(())
}

fn prepare_shm_buffer(fd: i32, state: &ProbeState) -> Result<i32, Error> {
    send_msg(fd, msg_bind(state.shm_name, IFACE_WL_SHM, 1, OBJ_SHM))?;
    let shm_fd = create_shared_buffer()?;
    send_msg_with_fd(fd, msg_shm_create_pool(), shm_fd)?;
    send_msg(fd, msg_shm_pool_create_buffer())?;
    Ok(shm_fd)
}

fn msg_get_registry() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_DISPLAY, WL_DISPLAY_GET_REGISTRY);
    msg.push_u32(OBJ_REGISTRY);
    msg.finish()
}

fn msg_bind(name: u32, interface: &str, version: u32, new_id: u32) -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_REGISTRY, WL_REGISTRY_BIND);
    msg.push_u32(name);
    msg.push_string(interface);
    msg.push_u32(version);
    msg.push_u32(new_id);
    msg.finish()
}

fn msg_create_surface() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_COMPOSITOR, WL_COMPOSITOR_CREATE_SURFACE);
    msg.push_u32(OBJ_SURFACE);
    msg.finish()
}

fn msg_get_xdg_surface() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_XDG_WM_BASE, XDG_WM_BASE_GET_XDG_SURFACE);
    msg.push_u32(OBJ_XDG_SURFACE);
    msg.push_u32(OBJ_SURFACE);
    msg.finish()
}

fn msg_get_toplevel() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_XDG_SURFACE, XDG_SURFACE_GET_TOPLEVEL);
    msg.push_u32(OBJ_XDG_TOPLEVEL);
    msg.finish()
}

fn msg_surface_commit() -> MsgBuf {
    MsgBuf::new(OBJ_SURFACE, WL_SURFACE_COMMIT).finish()
}

fn msg_surface_attach() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_SURFACE, WL_SURFACE_ATTACH);
    msg.push_u32(OBJ_BUFFER);
    msg.push_u32(0);
    msg.push_u32(0);
    msg.finish()
}

fn msg_shm_create_pool() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_SHM, WL_SHM_CREATE_POOL);
    msg.push_u32(OBJ_SHM_POOL);
    msg.push_u32(SHM_SIZE as u32);
    msg.finish()
}

fn msg_shm_pool_create_buffer() -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_SHM_POOL, WL_SHM_POOL_CREATE_BUFFER);
    msg.push_u32(OBJ_BUFFER);
    msg.push_u32(0);
    msg.push_u32(SHM_WIDTH as u32);
    msg.push_u32(SHM_HEIGHT as u32);
    msg.push_u32(SHM_STRIDE as u32);
    msg.push_u32(WL_SHM_FORMAT_XRGB8888);
    msg.finish()
}

fn msg_ack_configure(serial: u32) -> MsgBuf {
    let mut msg = MsgBuf::new(OBJ_XDG_SURFACE, XDG_SURFACE_ACK_CONFIGURE);
    msg.push_u32(serial);
    msg.finish()
}

fn msg_ack_configure_attach_and_surface_commit(serial: u32) -> MsgBuf {
    let ack = msg_ack_configure(serial);
    let attach = msg_surface_attach();
    let commit = msg_surface_commit();
    let mut msg = MsgBuf {
        bytes: [0; 256],
        len: 0,
    };
    msg.push_bytes(ack.as_slice());
    msg.push_bytes(attach.as_slice());
    if !cfg!(target_arch = "wasm32") {
        let mut callback = MsgBuf::new(OBJ_SURFACE, WL_SURFACE_FRAME);
        callback.push_u32(OBJ_FRAME_CALLBACK);
        msg.push_bytes(callback.finish().as_slice());
    }
    msg.push_bytes(commit.as_slice());
    msg
}

fn send_msg(fd: i32, msg: MsgBuf) -> Result<(), Error> {
    let deadline = socket_deadline(fd)?;
    let mut sent = 0usize;
    let bytes = msg.as_slice();
    while sent < bytes.len() {
        match raw_send(fd, &bytes[sent..]) {
            Ok(0) => return Err(Error::IOError),
            Ok(n) => sent = sent.saturating_add(n),
            Err(Error::WouldBlock) => wait_socket_ready(fd, POLLOUT, deadline)?,
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn send_msg_with_fd(fd: i32, msg: MsgBuf, send_fd: i32) -> Result<(), Error> {
    let deadline = socket_deadline(fd)?;
    let bytes = msg.as_slice();
    loop {
        match raw_sendmsg_with_fd(fd, bytes, send_fd) {
            Ok(n) if n == bytes.len() => return Ok(()),
            Ok(_) => return Err(Error::IOError),
            Err(Error::WouldBlock) => wait_socket_ready(fd, POLLOUT, deadline)?,
            Err(err) => return Err(err),
        }
    }
}

fn wait_until(
    fd: i32,
    recv: &mut RecvBuf,
    state: &mut ProbeState,
    done: impl Fn(&ProbeState) -> bool,
) -> Result<(), Error> {
    let mut scratch = [0u8; 1024];
    let deadline = socket_deadline(fd)?;
    loop {
        if done(state) {
            return Ok(());
        }
        if transport_monotonic_ns(fd)? >= deadline {
            return Err(Error::WouldBlock);
        }
        match raw_recv(fd, &mut scratch) {
            Ok(0) => return Err(Error::IOError),
            Ok(n) => {
                recv.append(&scratch[..n])?;
                process_events(fd, recv, state)?;
            }
            Err(Error::WouldBlock) => wait_socket_ready(fd, POLLIN, deadline)?,
            Err(err) => return Err(err),
        }
    }
}

fn socket_deadline(fd: i32) -> Result<u64, Error> {
    transport_monotonic_ns(fd)?
        .checked_add(SOCKET_IO_TIMEOUT_MS * 1_000_000)
        .ok_or(Error::InvalidArgument)
}

fn transport_monotonic_ns(fd: i32) -> Result<u64, Error> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if fd == CHANNEL_FD {
        // This freestanding KEX does not have a LinuxLibOS syscall
        // personality. Use the native boot's 1 kHz telemetry clock for the
        // shared channel rather than calling the retired Kernel Linux clock.
        let time = channel_io(libos_common::query_telemetry())?;
        return time
            .scheduler_ticks
            .checked_mul(1_000_000)
            .ok_or(Error::IOError);
    }
    let _ = fd;
    monotonic_ns()
}

fn monotonic_ns() -> Result<u64, Error> {
    let mut value = LinuxTimespec::default();
    raw_errno_translate(unsafe {
        raw_syscall3(NR_CLOCK_GETTIME, 1, &mut value as *mut _ as usize, 0)
    })?;
    if value.seconds < 0 || !(0..1_000_000_000).contains(&value.nanoseconds) {
        return Err(Error::IOError);
    }
    (value.seconds as u64)
        .checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(value.nanoseconds as u64))
        .ok_or(Error::IOError)
}

fn raw_ppoll(fds: *mut LinuxPollFd, count: usize, timeout: &LinuxTimespec) -> isize {
    // The raw Linux syscall may update its timeout on interruption.
    let mut remaining = *timeout;
    unsafe {
        raw_syscall6(
            NR_PPOLL,
            fds as usize,
            count,
            &mut remaining as *mut _ as usize,
            0,
            0,
            0,
        )
    }
}

fn wait_socket_ready(fd: i32, events: i16, deadline: u64) -> Result<(), Error> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if fd == CHANNEL_FD {
        let channel = channel().ok_or(Error::IOError)?;
        loop {
            let ready = channel_io(channel.readiness())?;
            if (events == POLLIN && ready.readable) || (events == POLLOUT && ready.writable) {
                return Ok(());
            }
            if ready.peer_gone {
                return Err(Error::IOError);
            }
            if transport_monotonic_ns(fd)? >= deadline {
                return Err(Error::WouldBlock);
            }
            // Yielding is a hint. Recheck readiness and the original
            // deadline even if the scheduler was busy.
            let _ = linux_compat::exo_yield_to(0);
        }
    }
    wait_socket_ready_with(fd, events, deadline, monotonic_ns, |item, timeout| {
        raw_ppoll(item, 1, timeout)
    })
}

fn wait_socket_ready_with(
    fd: i32,
    events: i16,
    deadline: u64,
    mut now: impl FnMut() -> Result<u64, Error>,
    mut poll: impl FnMut(&mut LinuxPollFd, &LinuxTimespec) -> isize,
) -> Result<(), Error> {
    if fd < 0 || !matches!(events, POLLIN | POLLOUT) {
        return Err(Error::InvalidArgument);
    }
    loop {
        let remaining = deadline
            .checked_sub(now()?)
            .filter(|value| *value != 0)
            .ok_or(Error::WouldBlock)?;
        let timeout = LinuxTimespec {
            seconds: (remaining / 1_000_000_000) as i64,
            nanoseconds: (remaining % 1_000_000_000) as i64,
        };
        let mut item = LinuxPollFd {
            fd,
            events,
            revents: 0,
        };
        let result = poll(&mut item, &timeout);
        if result == -EINTR {
            continue;
        }
        match raw_errno_translate(result)? {
            0 => return Err(Error::WouldBlock),
            1 if item.revents & events != 0 => return Ok(()),
            1 if item.revents & POLL_FAILURE != 0 => return Err(Error::IOError),
            _ => return Err(Error::IOError),
        }
    }
}

fn process_events(fd: i32, recv: &mut RecvBuf, state: &mut ProbeState) -> Result<(), Error> {
    let mut consumed = 0usize;
    while recv.len.saturating_sub(consumed) >= 8 {
        let object_id = read_u32(&recv.bytes, consumed);
        let szop = read_u32(&recv.bytes, consumed + 4);
        let msg_size = (szop >> 16) as usize;
        let opcode = (szop & 0xffff) as u16;
        if msg_size < 8 || msg_size > recv.bytes.len() || !msg_size.is_multiple_of(4) {
            return Err(Error::IOError);
        }
        if recv.len.saturating_sub(consumed) < msg_size {
            break;
        }
        let body_start = consumed + 8;
        let body_end = consumed + msg_size;
        handle_event(
            fd,
            object_id,
            opcode,
            &recv.bytes[body_start..body_end],
            state,
        )?;
        consumed += msg_size;
    }
    recv.consume(consumed);
    Ok(())
}

fn handle_event(
    fd: i32,
    object_id: u32,
    opcode: u16,
    body: &[u8],
    state: &mut ProbeState,
) -> Result<(), Error> {
    if object_id == CURSOR_FRAME && opcode == 0 {
        state.cursor_done = true;
    } else if object_id == POINTER
        && opcode == 0
        && body.len() == 16
        && read_u32(body, 4) == OBJ_SURFACE
        && !state.cursor_sent
    {
        // A second view of the same pool exercises independent wl_buffer
        // lifetime, a non-page-aligned offset and padded rows.
        let mut create = MsgBuf::new(OBJ_COMPOSITOR, WL_COMPOSITOR_CREATE_SURFACE);
        create.push_u32(CURSOR_SURFACE);
        send_msg(fd, create.finish())?;
        let mut buf = MsgBuf::new(OBJ_SHM_POOL, WL_SHM_POOL_CREATE_BUFFER);
        for v in [
            CURSOR_BUFFER,
            8 * 4,
            8,
            8,
            SHM_STRIDE as u32,
            WL_SHM_FORMAT_XRGB8888,
        ] {
            buf.push_u32(v);
        }
        send_msg(fd, buf.finish())?;
        let mut set = MsgBuf::new(POINTER, 0);
        for v in [read_u32(body, 0), CURSOR_SURFACE, 0, 0] {
            set.push_u32(v);
        }
        send_msg(fd, set.finish())?;
        let mut attach = MsgBuf::new(CURSOR_SURFACE, WL_SURFACE_ATTACH);
        for v in [CURSOR_BUFFER, 0, 0] {
            attach.push_u32(v);
        }
        send_msg(fd, attach.finish())?;
        let mut frame = MsgBuf::new(CURSOR_SURFACE, WL_SURFACE_FRAME);
        frame.push_u32(CURSOR_FRAME);
        send_msg(fd, frame.finish())?;
        send_msg(fd, MsgBuf::new(CURSOR_SURFACE, WL_SURFACE_COMMIT).finish())?;
        state.cursor_sent = true;
    } else if object_id == OBJ_FRAME_CALLBACK && opcode == 0 && body.len() == 4 {
        state.frame_done = true;
    } else if object_id == OBJ_REGISTRY && opcode == WL_REGISTRY_EVT_GLOBAL {
        handle_registry_global(body, state);
    } else if object_id == OBJ_XDG_WM_BASE && opcode == XDG_WM_BASE_EVT_PING {
        if body.len() >= 4 && !state.xdg_ping_seen {
            let _serial = read_u32(body, 0);
            state.xdg_ping_seen = true;
        }
    } else if object_id == OBJ_XDG_SURFACE && opcode == XDG_SURFACE_EVT_CONFIGURE && body.len() >= 4
    {
        let serial = read_u32(body, 0);
        send_msg(fd, msg_ack_configure_attach_and_surface_commit(serial))?;
        state.configure_seen = true;
        state.commit_after_configure_sent = true;
        state.configure_serial = serial;
        write_line(b"KAGIROI_XDG_CONFIGURE_SEEN\n");
        write_line(b"KAGIROI_XDG_ACK_CONFIGURE_OK\n");
        write_line(b"KAGIROI_WL_COMMIT_AFTER_CONFIGURE_OK\n");
    }
    Ok(())
}

fn handle_registry_global(body: &[u8], state: &mut ProbeState) {
    if body.len() < 12 {
        return;
    }
    let name = read_u32(body, 0);
    let Some((interface_start, interface_len, version_offset)) = string_field(body, 4) else {
        return;
    };
    if version_offset.saturating_add(4) > body.len() {
        return;
    }
    let version = read_u32(body, version_offset);
    let interface = &body[interface_start..interface_start + interface_len];
    if interface == IFACE_WL_COMPOSITOR.as_bytes() {
        state.compositor_name = name;
        state.compositor_version = version;
        write_line(b"KAGIROI_WL_COMPOSITOR_ADVERTISED\n");
    } else if interface == b"wl_seat" {
        state.seat_name = name;
    } else if interface == IFACE_WL_SHM.as_bytes() {
        state.shm_name = name;
        state.shm_version = version;
    } else if interface == IFACE_XDG_WM_BASE.as_bytes() {
        state.xdg_name = name;
        state.xdg_version = version;
        write_line(b"KAGIROI_XDG_WM_BASE_ADVERTISED\n");
    }
}

fn string_field(body: &[u8], offset: usize) -> Option<(usize, usize, usize)> {
    if offset.saturating_add(4) > body.len() {
        return None;
    }
    let raw_len = read_u32(body, offset) as usize;
    if raw_len == 0 {
        return None;
    }
    let start = offset + 4;
    let end = start.checked_add(raw_len)?;
    if end > body.len() {
        return None;
    }
    let value_len = raw_len.saturating_sub(1);
    let padded = (raw_len + 3) & !3;
    Some((start, value_len, start + padded))
}

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn write_line(bytes: &[u8]) {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if channel().is_some() {
        let _ = linux_compat::write_spawn_console(bytes);
        return;
    }
    let _ = sys_write(1, bytes.as_ptr(), bytes.len());
}

fn raw_socket_stream(nonblock: bool, cloexec: bool) -> Result<i32, Error> {
    let mut ty = SOCK_STREAM;
    if nonblock {
        ty |= SOCK_NONBLOCK;
    }
    if cloexec {
        ty |= SOCK_CLOEXEC;
    }
    let fd =
        raw_errno_translate(unsafe { raw_syscall3(NR_SOCKET, AF_UNIX as usize, ty as usize, 0) })?;
    Ok(fd as i32)
}

fn raw_connect(fd: i32, path: &str) -> Result<(), Error> {
    let sockaddr = build_sockaddr_un(path)?;
    let len = core::mem::size_of::<u16>() + path.len().saturating_add(1);
    raw_errno_translate(unsafe {
        raw_syscall3(
            NR_CONNECT,
            fd as usize,
            &sockaddr as *const LinuxSockaddrUn as usize,
            len,
        )
    })?;
    Ok(())
}

fn raw_send(fd: i32, bytes: &[u8]) -> Result<usize, Error> {
    if fd == CHANNEL_FD {
        return channel_io(
            channel()
                .ok_or(libos_common::Error::IOError)?
                .send(bytes, &[]),
        );
    }
    raw_errno_translate(unsafe {
        raw_syscall6(
            NR_SENDTO,
            fd as usize,
            bytes.as_ptr() as usize,
            bytes.len(),
            0,
            0,
            0,
        )
    })
}

fn raw_sendmsg_with_fd(fd: i32, bytes: &[u8], send_fd: i32) -> Result<usize, Error> {
    if fd == CHANNEL_FD {
        if send_fd != CHANNEL_POOL_FD {
            return Err(Error::InvalidArgument);
        }
        let pool = SharedRingCapRecordV1 {
            kind: WAYLAND_CHANNEL_RECORD_POOL_V1,
            extent: SHM_SIZE as u64,
            ..Default::default()
        };
        let channel = channel().ok_or(Error::IOError)?;
        return channel_io(channel.send(bytes, &[pool]));
    }
    let iov = LinuxIovec {
        iov_base: bytes.as_ptr() as u64,
        iov_len: bytes.len() as u64,
    };
    let cmsg_len = core::mem::size_of::<LinuxCmsghdr>() + core::mem::size_of::<i32>();
    let control_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    let mut control = [0u8; 32];
    if control_len > control.len() {
        return Err(Error::InvalidArgument);
    }
    let cmsg = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        let hdr = core::slice::from_raw_parts(
            (&cmsg as *const LinuxCmsghdr).cast::<u8>(),
            core::mem::size_of::<LinuxCmsghdr>(),
        );
        control[..hdr.len()].copy_from_slice(hdr);
    }
    let fd_offset = core::mem::size_of::<LinuxCmsghdr>();
    control[fd_offset..fd_offset + 4].copy_from_slice(&send_fd.to_le_bytes());
    let mut hdr = LinuxMsghdr {
        msg_name: 0,
        msg_namelen: 0,
        __pad1: 0,
        msg_iov: (&iov as *const LinuxIovec) as u64,
        msg_iovlen: 1,
        msg_control: control.as_mut_ptr() as u64,
        msg_controllen: control_len as u64,
        msg_flags: 0,
        __pad2: 0,
    };
    raw_errno_translate(unsafe {
        raw_syscall3(
            NR_SENDMSG,
            fd as usize,
            (&mut hdr as *mut LinuxMsghdr) as usize,
            0,
        )
    })
}

fn raw_recv(fd: i32, bytes: &mut [u8]) -> Result<usize, Error> {
    if fd == CHANNEL_FD {
        let channel = channel().ok_or(Error::IOError)?;
        return channel_io(channel.recv(bytes, &mut [])).map(|got| got.read);
    }
    raw_errno_translate(unsafe {
        raw_syscall6(
            NR_RECVFROM,
            fd as usize,
            bytes.as_mut_ptr() as usize,
            bytes.len(),
            0,
            0,
            0,
        )
    })
}

fn raw_close(fd: i32) -> Result<(), Error> {
    if fd == CHANNEL_POOL_FD {
        return Ok(());
    }
    if fd == CHANNEL_FD {
        return channel_io(channel().ok_or(libos_common::Error::IOError)?.shutdown());
    }
    raw_errno_translate(unsafe { raw_syscall1(NR_CLOSE, fd as usize) })?;
    Ok(())
}

fn create_shared_buffer() -> Result<i32, Error> {
    if channel().is_some() {
        // The compositor allocated the pool page with the rings.
        let address =
            usize::try_from(WAYLAND_CHANNEL_CHILD_UVA_V1).map_err(|_| Error::InvalidArgument)?;
        fill_shared_buffer(address + WAYLAND_CHANNEL_POOL_PAGE_V1 * 4096);
        return Ok(CHANNEL_POOL_FD);
    }
    let name = b"kagiroi-wayland-probe\0";
    let fd = raw_errno_translate(unsafe {
        raw_syscall3(NR_MEMFD_CREATE, name.as_ptr() as usize, 1, 0)
    })? as i32;
    if raw_ftruncate(fd, SHM_SIZE).is_err() {
        let _ = raw_close(fd);
        return Err(Error::IOError);
    }
    let addr = match raw_mmap(fd, SHM_SIZE) {
        Ok(addr) => addr,
        Err(err) => {
            let _ = raw_close(fd);
            return Err(err);
        }
    };
    fill_shared_buffer(addr);
    Ok(fd)
}

fn raw_ftruncate(fd: i32, len: usize) -> Result<(), Error> {
    raw_errno_translate(unsafe { raw_syscall3(NR_FTRUNCATE, fd as usize, len, 0) })?;
    Ok(())
}

fn raw_mmap(fd: i32, len: usize) -> Result<usize, Error> {
    raw_errno_translate(unsafe {
        raw_syscall6(
            NR_MMAP,
            0,
            len,
            PROT_READ | PROT_WRITE,
            MAP_SHARED,
            fd as usize,
            0,
        )
    })
}

fn fill_shared_buffer(addr: usize) {
    let pixels = addr as *mut u32;
    for y in 0..SHM_HEIGHT {
        for x in 0..SHM_WIDTH {
            let color = if ((x / 8) + (y / 8)) & 1 == 0 {
                0x0020_90ff
            } else {
                0x00f2_f6ff
            };
            unsafe {
                pixels.add(y * SHM_WIDTH + x).write_volatile(color);
            }
        }
    }
}

fn build_sockaddr_un(path: &str) -> Result<LinuxSockaddrUn, Error> {
    if path.len() >= 108 {
        return Err(Error::InvalidArgument);
    }
    let mut sockaddr = LinuxSockaddrUn {
        sun_family: AF_UNIX as u16,
        sun_path: [0; 108],
    };
    sockaddr.sun_path[..path.len()].copy_from_slice(path.as_bytes());
    Ok(sockaddr)
}

fn align_up(v: usize, a: usize) -> usize {
    if a == 0 {
        return v;
    }
    (v + (a - 1)) & !(a - 1)
}

fn raw_errno_translate(ret: isize) -> Result<usize, Error> {
    if ret >= 0 {
        return Ok(ret as usize);
    }
    match ret.saturating_neg() as usize {
        ENOENT => Err(Error::NotFound),
        EAGAIN => Err(Error::WouldBlock),
        EACCES => Err(Error::PermissionDenied),
        EINVAL => Err(Error::InvalidArgument),
        _ => Err(Error::IOError),
    }
}

#[cfg(target_arch = "wasm32")]
mod wasm_linux;
#[cfg(target_arch = "wasm32")]
use wasm_linux::raw_syscall6;
#[cfg(target_arch = "wasm32")]
unsafe fn raw_syscall1(nr: usize, a: usize) -> isize {
    unsafe { raw_syscall6(nr, a, 0, 0, 0, 0, 0) }
}
#[cfg(target_arch = "wasm32")]
unsafe fn raw_syscall3(nr: usize, a: usize, b: usize, c: usize) -> isize {
    unsafe { raw_syscall6(nr, a, b, c, 0, 0, 0) }
}
#[cfg(target_arch = "aarch64")]
unsafe fn raw_syscall1(nr: usize, a0: usize) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "svc #0",
            inlateout("x0") a0 as isize => ret,
            in("x8") nr,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
unsafe fn raw_syscall3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "svc #0",
            inlateout("x0") a0 as isize => ret,
            in("x1") a1,
            in("x2") a2,
            in("x8") nr,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "aarch64")]
unsafe fn raw_syscall6(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "svc #0",
            inlateout("x0") a0 as isize => ret,
            in("x1") a1,
            in("x2") a2,
            in("x3") a3,
            in("x4") a4,
            in("x5") a5,
            in("x8") nr,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
unsafe fn raw_syscall1(nr: usize, a0: usize) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a0 as isize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
unsafe fn raw_syscall3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a0 as isize,
            in("rsi") a1 as isize,
            in("rdx") a2 as isize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
    }
    ret
}

#[cfg(target_arch = "x86_64")]
unsafe fn raw_syscall6(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
) -> isize {
    let ret: isize;
    unsafe {
        asm!(
            "syscall",
            inlateout("rax") nr as isize => ret,
            in("rdi") a0 as isize,
            in("rsi") a1 as isize,
            in("rdx") a2 as isize,
            in("r10") a3 as isize,
            in("r8") a4 as isize,
            in("r9") a5 as isize,
            lateout("rcx") _,
            lateout("r11") _,
            options(nostack)
        );
    }
    ret
}

#[cfg(all(not(test), target_os = "none"))]
#[panic_handler]
fn panic(_info: &PanicInfo) -> ! {
    loop {}
}
