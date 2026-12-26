use alloc::string::String;
use alloc::vec::Vec;

use crate::fd_registry::FdTargetKind;
use crate::server::ipc::unix_socket::UnixSocketRegistry;
use crate::{Error, Result};

const AF_UNIX: i32 = 1;
const SOCK_STREAM: i32 = 1;
const SOCK_NONBLOCK: i32 = 0x0000_0800;
const SOCK_CLOEXEC: i32 = 0x0008_0000;
const SOL_SOCKET: i32 = 1;
const SO_TYPE: i32 = 3;
const SO_ERROR: i32 = 4;
const SO_SNDBUF: i32 = 7;
const SO_RCVBUF: i32 = 8;
const SO_PASSCRED: i32 = 16;
const SO_PEERCRED: i32 = 17;
const SCM_RIGHTS: i32 = 1;
const SHUT_RD: i32 = 0;
const SHUT_WR: i32 = 1;
const SHUT_RDWR: i32 = 2;
const MSG_NOSIGNAL: u32 = 0x0000_4000;
const MSG_CMSG_CLOEXEC: u32 = 0x4000_0000;
const DEFAULT_SOCKBUF_BYTES: i32 = 212_992;
const MAX_IOVEC_COUNT: usize = 1024;
const MAX_MSG_BYTES: usize = 16 * 1024 * 1024;
const MAX_RIGHTS_COUNT: usize = 1024;

#[repr(C)]
#[derive(Clone, Copy)]
struct LinuxIovec {
    iov_base: u64,
    iov_len: u64,
}

#[repr(C)]
#[derive(Clone, Copy)]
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
#[derive(Clone, Copy)]
struct LinuxCmsghdr {
    cmsg_len: usize,
    cmsg_level: i32,
    cmsg_type: i32,
}

#[cfg(target_arch = "aarch64")]
const NR_SOCKET: usize = 198;
#[cfg(target_arch = "aarch64")]
const NR_SOCKETPAIR: usize = 199;
#[cfg(target_arch = "aarch64")]
const NR_BIND: usize = 200;
#[cfg(target_arch = "aarch64")]
const NR_LISTEN: usize = 201;
#[cfg(target_arch = "aarch64")]
const NR_ACCEPT: usize = 202;
#[cfg(target_arch = "aarch64")]
const NR_CONNECT: usize = 203;
#[cfg(target_arch = "aarch64")]
const NR_SENDTO: usize = 206;
#[cfg(target_arch = "aarch64")]
const NR_RECVFROM: usize = 207;
#[cfg(target_arch = "aarch64")]
const NR_SETSOCKOPT: usize = 208;
#[cfg(target_arch = "aarch64")]
const NR_GETSOCKOPT: usize = 209;
#[cfg(target_arch = "aarch64")]
const NR_SHUTDOWN: usize = 210;
#[cfg(target_arch = "aarch64")]
const NR_SENDMSG: usize = 211;
#[cfg(target_arch = "aarch64")]
const NR_RECVMSG: usize = 212;
#[cfg(target_arch = "aarch64")]
const NR_ACCEPT4: usize = 242;

#[cfg(target_arch = "x86_64")]
const NR_SOCKET: usize = 41;
#[cfg(target_arch = "x86_64")]
const NR_CONNECT: usize = 42;
#[cfg(target_arch = "x86_64")]
const NR_ACCEPT: usize = 43;
#[cfg(target_arch = "x86_64")]
const NR_SENDTO: usize = 44;
#[cfg(target_arch = "x86_64")]
const NR_RECVFROM: usize = 45;
#[cfg(target_arch = "x86_64")]
const NR_SENDMSG: usize = 46;
#[cfg(target_arch = "x86_64")]
const NR_RECVMSG: usize = 47;
#[cfg(target_arch = "x86_64")]
const NR_SHUTDOWN: usize = 48;
#[cfg(target_arch = "x86_64")]
const NR_BIND: usize = 49;
#[cfg(target_arch = "x86_64")]
const NR_LISTEN: usize = 50;
#[cfg(target_arch = "x86_64")]
const NR_SOCKETPAIR: usize = 53;
#[cfg(target_arch = "x86_64")]
const NR_SETSOCKOPT: usize = 54;
#[cfg(target_arch = "x86_64")]
const NR_GETSOCKOPT: usize = 55;
#[cfg(target_arch = "x86_64")]
const NR_ACCEPT4: usize = 288;

#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SOCKET: usize = 41;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_CONNECT: usize = 42;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_ACCEPT: usize = 43;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SENDTO: usize = 44;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_RECVFROM: usize = 45;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SENDMSG: usize = 46;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_RECVMSG: usize = 47;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SHUTDOWN: usize = 48;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_BIND: usize = 49;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_LISTEN: usize = 50;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SOCKETPAIR: usize = 53;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_SETSOCKOPT: usize = 54;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_GETSOCKOPT: usize = 55;
#[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
const NR_ACCEPT4: usize = 288;

#[inline(always)]
fn align_up(value: usize, align: usize) -> usize {
    if align == 0 {
        return value;
    }
    (value + (align - 1)) & !(align - 1)
}

#[inline]
fn checked_add_u64(base: u64, add: usize) -> Result<u64> {
    base.checked_add(add as u64).ok_or(Error::InvalidArgument)
}

#[inline]
fn parse_socket_type(sock_type: i32) -> Result<(bool, bool)> {
    let nonblock = (sock_type & SOCK_NONBLOCK) != 0;
    let cloexec = (sock_type & SOCK_CLOEXEC) != 0;
    let base = sock_type & !(SOCK_NONBLOCK | SOCK_CLOEXEC);
    if base != SOCK_STREAM {
        return Err(Error::InvalidArgument);
    }
    Ok((nonblock, cloexec))
}

#[inline]
fn parse_sockaddr_un_path(addr: u64, addr_len: usize) -> Result<String> {
    if addr == 0 || addr_len < 3 {
        return Err(Error::InvalidArgument);
    }
    let raw = unsafe { core::slice::from_raw_parts(addr as *const u8, addr_len) };
    let family = u16::from_ne_bytes([raw[0], raw[1]]) as i32;
    if family != AF_UNIX {
        return Err(Error::InvalidArgument);
    }
    let path_raw = &raw[2..];
    let path_len = path_raw
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(path_raw.len());
    if path_len == 0 {
        return Err(Error::InvalidArgument);
    }
    let path = core::str::from_utf8(&path_raw[..path_len]).map_err(|_| Error::InvalidArgument)?;
    Ok(String::from(path))
}

#[inline]
fn user_slice<'a>(ptr: u64, len: usize) -> Result<&'a [u8]> {
    if len == 0 {
        let empty = unsafe {
            core::slice::from_raw_parts(core::ptr::NonNull::<u8>::dangling().as_ptr(), 0)
        };
        return Ok(empty);
    }
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let slice = unsafe { core::slice::from_raw_parts(ptr as *const u8, len) };
    Ok(slice)
}

#[inline]
fn user_slice_mut<'a>(ptr: u64, len: usize) -> Result<&'a mut [u8]> {
    if len == 0 {
        let empty = unsafe {
            core::slice::from_raw_parts_mut(core::ptr::NonNull::<u8>::dangling().as_ptr(), 0)
        };
        return Ok(empty);
    }
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let slice = unsafe { core::slice::from_raw_parts_mut(ptr as *mut u8, len) };
    Ok(slice)
}

#[inline]
fn write_fd_pair(out_ptr: u64, fd0: i32, fd1: i32) -> Result<()> {
    if out_ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    unsafe {
        let out = out_ptr as *mut i32;
        out.write_unaligned(fd0);
        out.add(1).write_unaligned(fd1);
    }
    Ok(())
}

#[inline]
fn read_u32_unaligned(ptr: u64) -> Result<u32> {
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let value = unsafe { (ptr as *const u32).read_unaligned() };
    Ok(value)
}

#[inline]
fn write_u32_unaligned(ptr: u64, value: u32) -> Result<()> {
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    unsafe {
        (ptr as *mut u32).write_unaligned(value);
    }
    Ok(())
}

#[inline]
fn read_msghdr(ptr: u64) -> Result<LinuxMsghdr> {
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr = unsafe { (ptr as *const LinuxMsghdr).read_unaligned() };
    Ok(hdr)
}

#[inline]
fn write_msghdr(ptr: u64, hdr: LinuxMsghdr) -> Result<()> {
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    unsafe {
        (ptr as *mut LinuxMsghdr).write_unaligned(hdr);
    }
    Ok(())
}

#[inline]
fn read_iovec(iov_base_ptr: u64, index: usize) -> Result<LinuxIovec> {
    let elem_size = core::mem::size_of::<LinuxIovec>();
    let off = index.checked_mul(elem_size).ok_or(Error::InvalidArgument)?;
    let ptr = checked_add_u64(iov_base_ptr, off)?;
    let iov = unsafe { (ptr as *const LinuxIovec).read_unaligned() };
    Ok(iov)
}

#[inline]
fn read_cmsghdr(ptr: u64) -> Result<LinuxCmsghdr> {
    if ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr = unsafe { (ptr as *const LinuxCmsghdr).read_unaligned() };
    Ok(hdr)
}

#[inline]
fn write_sockopt_value(optval_ptr: u64, optlen_ptr: u64, value: &[u8]) -> Result<usize> {
    if optval_ptr == 0 || optlen_ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let req_len = read_u32_unaligned(optlen_ptr)? as usize;
    if req_len < value.len() {
        return Err(Error::InvalidArgument);
    }
    let out = user_slice_mut(optval_ptr, value.len())?;
    out.copy_from_slice(value);
    write_u32_unaligned(optlen_ptr, value.len() as u32)?;
    Ok(0)
}

#[inline]
fn read_sockopt_i32(optval_ptr: u64, optlen: usize) -> Result<i32> {
    let need = core::mem::size_of::<i32>();
    if optlen < need || optval_ptr == 0 {
        return Err(Error::InvalidArgument);
    }
    let bytes = user_slice(optval_ptr, need)?;
    Ok(i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

#[inline]
fn validate_sendmsg_flags(flags: u32) -> Result<()> {
    if (flags & !(MSG_NOSIGNAL | MSG_CMSG_CLOEXEC)) != 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

#[inline]
fn validate_recvmsg_flags(flags: u32) -> Result<()> {
    if (flags & !MSG_CMSG_CLOEXEC) != 0 {
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

fn gather_iovec_payload(msg: &LinuxMsghdr) -> Result<Vec<u8>> {
    let iov_count = usize::try_from(msg.msg_iovlen).map_err(|_| Error::InvalidArgument)?;
    if iov_count > MAX_IOVEC_COUNT {
        return Err(Error::InvalidArgument);
    }
    if iov_count == 0 {
        return Ok(Vec::new());
    }
    if msg.msg_iov == 0 {
        return Err(Error::InvalidArgument);
    }

    let mut total = 0usize;
    for idx in 0..iov_count {
        let iov = read_iovec(msg.msg_iov, idx)?;
        let len = usize::try_from(iov.iov_len).map_err(|_| Error::InvalidArgument)?;
        if len > 0 && iov.iov_base == 0 {
            return Err(Error::InvalidArgument);
        }
        total = total.checked_add(len).ok_or(Error::InvalidArgument)?;
        if total > MAX_MSG_BYTES {
            return Err(Error::InvalidArgument);
        }
    }

    let mut out = Vec::with_capacity(total);
    for idx in 0..iov_count {
        let iov = read_iovec(msg.msg_iov, idx)?;
        let len = usize::try_from(iov.iov_len).map_err(|_| Error::InvalidArgument)?;
        let chunk = user_slice(iov.iov_base, len)?;
        out.extend_from_slice(chunk);
    }
    Ok(out)
}

fn iovec_total_len(msg: &LinuxMsghdr) -> Result<usize> {
    let iov_count = usize::try_from(msg.msg_iovlen).map_err(|_| Error::InvalidArgument)?;
    if iov_count > MAX_IOVEC_COUNT {
        return Err(Error::InvalidArgument);
    }
    if iov_count == 0 {
        return Ok(0);
    }
    if msg.msg_iov == 0 {
        return Err(Error::InvalidArgument);
    }

    let mut total = 0usize;
    for idx in 0..iov_count {
        let iov = read_iovec(msg.msg_iov, idx)?;
        let len = usize::try_from(iov.iov_len).map_err(|_| Error::InvalidArgument)?;
        if len > 0 && iov.iov_base == 0 {
            return Err(Error::InvalidArgument);
        }
        total = total.checked_add(len).ok_or(Error::InvalidArgument)?;
        if total > MAX_MSG_BYTES {
            return Err(Error::InvalidArgument);
        }
    }
    Ok(total)
}

fn scatter_iovec_payload(msg: &LinuxMsghdr, payload: &[u8]) -> Result<()> {
    let iov_count = usize::try_from(msg.msg_iovlen).map_err(|_| Error::InvalidArgument)?;
    if iov_count > MAX_IOVEC_COUNT {
        return Err(Error::InvalidArgument);
    }
    if payload.is_empty() {
        return Ok(());
    }
    if iov_count == 0 || msg.msg_iov == 0 {
        return Err(Error::InvalidArgument);
    }

    let mut copied = 0usize;
    for idx in 0..iov_count {
        if copied >= payload.len() {
            break;
        }
        let iov = read_iovec(msg.msg_iov, idx)?;
        let len = usize::try_from(iov.iov_len).map_err(|_| Error::InvalidArgument)?;
        if len == 0 {
            continue;
        }
        let take = core::cmp::min(len, payload.len() - copied);
        let out = user_slice_mut(iov.iov_base, take)?;
        out.copy_from_slice(&payload[copied..copied + take]);
        copied = copied.saturating_add(take);
    }
    if copied != payload.len() {
        return Err(Error::IOError);
    }
    Ok(())
}

fn parse_sendmsg_rights(msg: &LinuxMsghdr) -> Result<Vec<i32>> {
    let controllen = usize::try_from(msg.msg_controllen).map_err(|_| Error::InvalidArgument)?;
    if controllen == 0 {
        return Ok(Vec::new());
    }
    if msg.msg_control == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    if controllen < hdr_len {
        return Err(Error::InvalidArgument);
    }
    let hdr = read_cmsghdr(msg.msg_control)?;
    if hdr.cmsg_len < hdr_len || hdr.cmsg_len > controllen {
        return Err(Error::InvalidArgument);
    }
    if hdr.cmsg_level != SOL_SOCKET || hdr.cmsg_type != SCM_RIGHTS {
        return Err(Error::InvalidArgument);
    }
    let aligned = align_up(hdr.cmsg_len, core::mem::size_of::<usize>());
    if aligned > controllen || controllen > aligned {
        return Err(Error::InvalidArgument);
    }
    let payload_len = hdr.cmsg_len - hdr_len;
    if payload_len % 4 != 0 {
        return Err(Error::InvalidArgument);
    }
    let rights_count = payload_len / 4;
    if rights_count > MAX_RIGHTS_COUNT {
        return Err(Error::InvalidArgument);
    }
    if payload_len == 0 {
        return Ok(Vec::new());
    }
    let payload_ptr = checked_add_u64(msg.msg_control, hdr_len)?;
    let payload = user_slice(payload_ptr, payload_len)?;
    let mut rights = Vec::with_capacity(rights_count);
    for chunk in payload.chunks_exact(4) {
        rights.push(i32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Ok(rights)
}

fn recvmsg_max_rights(msg: &LinuxMsghdr) -> Result<usize> {
    let controllen = usize::try_from(msg.msg_controllen).map_err(|_| Error::InvalidArgument)?;
    if controllen == 0 {
        return Ok(0);
    }
    if msg.msg_control == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    if controllen < hdr_len {
        return Err(Error::InvalidArgument);
    }
    let align = core::mem::size_of::<usize>();
    let mut max_rights = 0usize;
    while max_rights < MAX_RIGHTS_COUNT {
        let next = max_rights.checked_add(1).ok_or(Error::InvalidArgument)?;
        let payload_len = next.checked_mul(4).ok_or(Error::InvalidArgument)?;
        let cmsg_len = hdr_len
            .checked_add(payload_len)
            .ok_or(Error::InvalidArgument)?;
        if align_up(cmsg_len, align) > controllen {
            break;
        }
        max_rights = next;
    }
    Ok(max_rights)
}

fn validate_raw_host_recvmsg_control_capacity(msg: &LinuxMsghdr) -> Result<usize> {
    let max_rights = recvmsg_max_rights(msg)?;
    if max_rights != MAX_RIGHTS_COUNT {
        return Err(Error::InvalidArgument);
    }
    Ok(max_rights)
}

fn write_recvmsg_rights(msg: &mut LinuxMsghdr, rights: &[i32]) -> Result<()> {
    let controllen = usize::try_from(msg.msg_controllen).map_err(|_| Error::InvalidArgument)?;
    if rights.is_empty() {
        msg.msg_controllen = 0;
        return Ok(());
    }
    if msg.msg_control == 0 || controllen == 0 {
        return Err(Error::InvalidArgument);
    }
    let hdr_len = core::mem::size_of::<LinuxCmsghdr>();
    if controllen < hdr_len {
        return Err(Error::InvalidArgument);
    }
    let payload_len = rights.len().checked_mul(4).ok_or(Error::InvalidArgument)?;
    let cmsg_len = hdr_len
        .checked_add(payload_len)
        .ok_or(Error::InvalidArgument)?;
    let aligned_len = align_up(cmsg_len, core::mem::size_of::<usize>());
    if aligned_len > controllen {
        return Err(Error::InvalidArgument);
    }
    let control = user_slice_mut(msg.msg_control, controllen)?;
    control.fill(0);
    let hdr = LinuxCmsghdr {
        cmsg_len,
        cmsg_level: SOL_SOCKET,
        cmsg_type: SCM_RIGHTS,
    };
    unsafe {
        (control.as_mut_ptr() as *mut LinuxCmsghdr).write_unaligned(hdr);
    }
    let mut off = hdr_len;
    for fd in rights {
        control[off..off + 4].copy_from_slice(&fd.to_le_bytes());
        off = off.saturating_add(4);
    }
    msg.msg_controllen = aligned_len as u64;
    Ok(())
}

pub fn handle_socket_accept(nr: usize, args: [u64; 6]) -> Result<usize> {
    let sockets = UnixSocketRegistry::default();
    match nr {
        NR_SOCKET => {
            let domain = args[0] as i32;
            let sock_type = args[1] as i32;
            let protocol = args[2] as i32;
            if domain != AF_UNIX || protocol != 0 {
                return Err(Error::InvalidArgument);
            }
            let (nonblock, cloexec) = parse_socket_type(sock_type)?;
            sockets
                .socket_stream(nonblock, cloexec)
                .map(|fd| fd as usize)
        }
        NR_SOCKETPAIR => {
            let domain = args[0] as i32;
            let sock_type = args[1] as i32;
            let protocol = args[2] as i32;
            if domain != AF_UNIX || protocol != 0 {
                return Err(Error::InvalidArgument);
            }
            let (nonblock, cloexec) = parse_socket_type(sock_type)?;
            let (fd0, fd1) = crate::socketpair_create_with_flags(nonblock, cloexec)?;
            if let Err(err) = write_fd_pair(args[3], fd0, fd1) {
                let _ = crate::fd_close(fd0);
                let _ = crate::fd_close(fd1);
                return Err(err);
            }
            Ok(0)
        }
        NR_BIND => {
            let fd = args[0] as i32;
            let path = parse_sockaddr_un_path(args[1], args[2] as usize)?;
            sockets.bind(fd, path.as_str())?;
            Ok(0)
        }
        NR_LISTEN => {
            let fd = args[0] as i32;
            let backlog = args[1] as i32;
            sockets.listen(fd, backlog)?;
            Ok(0)
        }
        NR_CONNECT => {
            let fd = args[0] as i32;
            let path = parse_sockaddr_un_path(args[1], args[2] as usize)?;
            sockets.connect(fd, path.as_str())?;
            Ok(0)
        }
        NR_ACCEPT | NR_ACCEPT4 => {
            let fd = args[0] as i32;
            let flags = if nr == NR_ACCEPT4 { args[3] as i32 } else { 0 };
            if (flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC)) != 0 {
                return Err(Error::InvalidArgument);
            }
            let nonblock = (flags & SOCK_NONBLOCK) != 0;
            let cloexec = (flags & SOCK_CLOEXEC) != 0;
            sockets
                .accept4(fd, nonblock, cloexec)
                .map(|newfd| newfd as usize)
        }
        NR_SENDTO => {
            let fd = args[0] as i32;
            let payload = user_slice(args[1], args[2] as usize)?;
            crate::unix_socket::send(fd, payload)
        }
        NR_RECVFROM => {
            let fd = args[0] as i32;
            let payload = user_slice_mut(args[1], args[2] as usize)?;
            crate::unix_socket::recv(fd, payload)
        }
        NR_SETSOCKOPT => {
            let level = args[1] as i32;
            let optname = args[2] as i32;
            let optval = args[3];
            let optlen = args[4] as usize;
            if level != SOL_SOCKET {
                return Err(Error::InvalidArgument);
            }
            match optname {
                SO_SNDBUF | SO_RCVBUF => {
                    let value = read_sockopt_i32(optval, optlen)?;
                    if value <= 0 {
                        return Err(Error::InvalidArgument);
                    }
                    Ok(0)
                }
                SO_PASSCRED => {
                    let _ = read_sockopt_i32(optval, optlen)?;
                    Ok(0)
                }
                _ => Err(Error::InvalidArgument),
            }
        }
        NR_GETSOCKOPT => {
            let fd = args[0] as i32;
            let level = args[1] as i32;
            let optname = args[2] as i32;
            let optval_ptr = args[3];
            let optlen_ptr = args[4];
            if level != SOL_SOCKET || optval_ptr == 0 || optlen_ptr == 0 {
                return Err(Error::InvalidArgument);
            }
            match optname {
                SO_TYPE => write_sockopt_value(optval_ptr, optlen_ptr, &SOCK_STREAM.to_le_bytes()),
                SO_ERROR => write_sockopt_value(optval_ptr, optlen_ptr, &0i32.to_le_bytes()),
                SO_SNDBUF | SO_RCVBUF => write_sockopt_value(
                    optval_ptr,
                    optlen_ptr,
                    &DEFAULT_SOCKBUF_BYTES.to_le_bytes(),
                ),
                SO_PEERCRED => {
                    let (pid, uid, gid) = crate::unix_socket::getsockopt_peercred(fd)?;
                    let mut out = [0u8; 12];
                    out[0..4].copy_from_slice(&(pid as i32).to_le_bytes());
                    out[4..8].copy_from_slice(&(uid as i32).to_le_bytes());
                    out[8..12].copy_from_slice(&(gid as i32).to_le_bytes());
                    write_sockopt_value(optval_ptr, optlen_ptr, &out)
                }
                _ => Err(Error::InvalidArgument),
            }
        }
        NR_SHUTDOWN => {
            let fd = args[0] as i32;
            let how = args[1] as i32;
            if !matches!(how, SHUT_RD | SHUT_WR | SHUT_RDWR) {
                return Err(Error::InvalidArgument);
            }
            crate::unix_socket::shutdown(fd, how)?;
            Ok(0)
        }
        NR_SENDMSG => {
            let fd = args[0] as i32;
            let msg_ptr = args[1];
            let flags = args[2] as u32;
            validate_sendmsg_flags(flags)?;
            let msg = read_msghdr(msg_ptr)?;
            if msg.msg_name != 0 || msg.msg_namelen != 0 {
                return Err(Error::InvalidArgument);
            }
            let payload = gather_iovec_payload(&msg)?;
            let rights = parse_sendmsg_rights(&msg)?;
            crate::unix_socket::sendmsg_with_fds(fd, payload.as_slice(), rights.as_slice())
        }
        NR_RECVMSG => {
            let fd = args[0] as i32;
            let msg_ptr = args[1];
            let flags = args[2] as u32;
            validate_recvmsg_flags(flags)?;
            let mut msg = read_msghdr(msg_ptr)?;
            if msg.msg_name != 0 || msg.msg_namelen != 0 {
                return Err(Error::InvalidArgument);
            }
            let payload_cap = iovec_total_len(&msg)?;
            let mut recv_buf = Vec::new();
            recv_buf.resize(payload_cap, 0);
            let max_rights = match crate::fd_registry::target_kind(fd)? {
                FdTargetKind::RawHost => validate_raw_host_recvmsg_control_capacity(&msg)?,
                _ => recvmsg_max_rights(&msg)?,
            };
            let cmsg_cloexec = (flags & MSG_CMSG_CLOEXEC) != 0;
            let (read_len, rights) = crate::unix_socket::recvmsg_with_fds(
                fd,
                recv_buf.as_mut_slice(),
                max_rights,
                cmsg_cloexec,
            )?;
            if read_len > recv_buf.len() {
                return Err(Error::IOError);
            }
            scatter_iovec_payload(&msg, &recv_buf[..read_len])?;
            msg.msg_flags = 0;
            write_recvmsg_rights(&mut msg, rights.as_slice())?;
            write_msghdr(msg_ptr, msg)?;
            Ok(read_len)
        }
        _ => Err(Error::NotFound),
    }
}
