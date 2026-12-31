//! A `NETLINK_KOBJECT_UEVENT` monitor answered by the libOS (stage B7-4,
//! `image/uevent.rs`): the socket's checks, its address, the classic BPF
//! subset libudev attaches, and the libudev packet of one change of the
//! forwarded FIDO device, tested on the host. The device's changes come from
//! the Kernel as fixed records (`abi::fido_device`), only to a process
//! holding the FIDO grant. Nothing here allocates.

use abi::fido_device::EventRecordV1;

pub const AF_NETLINK: u64 = 16;
pub const NETLINK_KOBJECT_UEVENT: u64 = 15;
/// The udev multicast group (libudev's `UDEV_MONITOR_UDEV`).
pub const UDEV_GROUP: u32 = 2;
pub const SOL_SOCKET: u64 = 1;
pub const SO_TYPE: u64 = 3;
pub const SO_RCVBUF: u64 = 8;
pub const SO_PASSCRED: u64 = 16;
pub const SO_ATTACH_FILTER: u64 = 26;
pub const SO_DETACH_FILTER: u64 = 27;
pub const SO_RCVBUFFORCE: u64 = 33;
pub const MAX_BUFFER: i32 = 65536;
/// The instructions a filter keeps (libudev builds a few dozen).
pub const MAX_FILTER_OPS: usize = 256;
pub const ADDRESS_BYTES: usize = 12;
/// One packet: the libudev header and the properties of one change.
pub const MAX_PACKET: usize = 512;
pub const O_NONBLOCK: u64 = 0o4000;
pub const O_CLOEXEC: u64 = 0o2000000;
pub const MSG_PEEK: u64 = 0x2;
pub const MSG_TRUNC: u64 = 0x20;
pub const MSG_DONTWAIT: u64 = 0x40;
pub const MSG_CTRUNC: u32 = 0x8;

pub const EACCES: i64 = 13;
pub const EINVAL: i64 = 22;
pub const ENOPROTOOPT: i64 = 92;
pub const EPROTONOSUPPORT: i64 = 93;
pub const EOPNOTSUPP: i64 = 95;

/// socket(AF_NETLINK, type, NETLINK_KOBJECT_UEVENT): a raw or datagram
/// socket, non-blocking (no blocking receive is offered: never silently
/// change the mode). The answer is what SO_TYPE reports.
pub fn socket_type(ty: u64) -> Result<i32, i64> {
    if ty & !(O_NONBLOCK | O_CLOEXEC | 15) != 0 || !matches!(ty & 15, 2 | 3) {
        return Err(-EPROTONOSUPPORT);
    }
    if ty & O_NONBLOCK == 0 {
        return Err(-EOPNOTSUPP);
    }
    Ok((ty & 15) as i32)
}

/// A `struct sockaddr_nl`.
pub fn address(port: u32, groups: u32) -> [u8; ADDRESS_BYTES] {
    let mut b = [0u8; ADDRESS_BYTES];
    b[..2].copy_from_slice(&(AF_NETLINK as u16).to_ne_bytes());
    b[4..8].copy_from_slice(&port.to_ne_bytes());
    b[8..].copy_from_slice(&groups.to_ne_bytes());
    b
}

/// bind's address: (port, groups). Only the udev group or none.
pub fn bind_address(raw: &[u8]) -> Result<(u32, u32), i64> {
    let raw: &[u8; ADDRESS_BYTES] = raw
        .get(..ADDRESS_BYTES)
        .and_then(|b| b.try_into().ok())
        .ok_or(-EINVAL)?;
    if u16::from_ne_bytes([raw[0], raw[1]]) != AF_NETLINK as u16 {
        return Err(-EINVAL);
    }
    let port = u32::from_ne_bytes([raw[4], raw[5], raw[6], raw[7]]);
    let groups = u32::from_ne_bytes([raw[8], raw[9], raw[10], raw[11]]);
    if !matches!(groups, 0 | UDEV_GROUP) {
        return Err(-EOPNOTSUPP);
    }
    Ok((port, groups))
}

/// SO_RCVBUF's stored value (Linux doubles the request).
pub fn receive_buffer(requested: i32) -> i32 {
    requested.saturating_mul(2).clamp(2304, MAX_BUFFER)
}

/// The classic socket BPF subset libudev uses: loads are in network order,
/// an out-of-packet load drops the datagram, RET K is the retained length.
pub struct Filter {
    ops: [[u8; 8]; MAX_FILTER_OPS],
    len: usize,
}

impl Filter {
    pub const fn empty() -> Self {
        Self {
            ops: [[0; 8]; MAX_FILTER_OPS],
            len: 0,
        }
    }

    pub const fn attached(&self) -> bool {
        self.len != 0
    }

    pub fn detach(&mut self) {
        self.len = 0;
    }

    /// Attach the program in `bytes` (whole 8-byte instructions); false and
    /// unchanged when it is not one this subset runs.
    pub fn attach(&mut self, bytes: &[u8]) -> bool {
        let count = bytes.len() / 8;
        if bytes.is_empty() || !bytes.len().is_multiple_of(8) || count > MAX_FILTER_OPS {
            return false;
        }
        for (pc, raw) in bytes.chunks_exact(8).enumerate() {
            let code = u16::from_le_bytes([raw[0], raw[1]]);
            let ok = match code {
                0x20 | 0x54 => pc + 1 < count,
                0x15 => pc + 1 + usize::from(raw[2].max(raw[3])) < count,
                0x06 => true,
                _ => false,
            };
            if !ok {
                return false;
            }
        }
        for (op, raw) in self.ops.iter_mut().zip(bytes.chunks_exact(8)) {
            op.copy_from_slice(raw);
        }
        self.len = count;
        true
    }

    /// The bytes of `packet` the filter keeps (all without a filter).
    pub fn length(&self, packet: &[u8]) -> usize {
        if self.len == 0 {
            return packet.len();
        }
        let mut a = 0u32;
        let mut pc = 0;
        while pc < self.len {
            let o = self.ops[pc];
            pc += 1;
            let k = u32::from_le_bytes([o[4], o[5], o[6], o[7]]);
            match u16::from_le_bytes([o[0], o[1]]) {
                0x20 => {
                    let Some(word) = packet.get(k as usize..).and_then(|b| b.get(..4)) else {
                        return 0;
                    };
                    a = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
                }
                0x54 => a &= k,
                0x15 => pc += usize::from(if a == k { o[2] } else { o[3] }),
                _ => return packet.len().min(k as usize),
            }
        }
        0
    }
}

/// Bytes written into a fixed buffer; `None` once it would overflow.
struct Out<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Out<'_> {
    fn bytes(&mut self, b: &[u8]) -> Option<()> {
        let end = self.len.checked_add(b.len())?;
        self.buf.get_mut(self.len..end)?.copy_from_slice(b);
        self.len = end;
        Some(())
    }

    fn number(&mut self, mut v: u64, radix: u64, width: usize, upper: bool) -> Option<()> {
        let mut digits = [0u8; 20];
        let mut at = digits.len();
        loop {
            at -= 1;
            let d = (v % radix) as u8;
            digits[at] = match d {
                0..=9 => b'0' + d,
                _ if upper => b'A' + d - 10,
                _ => b'a' + d - 10,
            };
            v /= radix;
            if v == 0 && digits.len() - at >= width {
                break;
            }
        }
        self.bytes(&digits[at..])
    }
}

/// The libudev packet of change `e` into `out`: its length. The device path
/// is the served sysfs tree's (`abi::linux_fido_sysfs::DevPath`).
pub fn packet(e: &EventRecordV1, out: &mut [u8]) -> Option<usize> {
    let mut w = Out { buf: out, len: 40 };
    w.bytes(if e.added {
        b"ACTION=add"
    } else {
        b"ACTION=remove"
    })?;
    w.bytes(b"\0DEVPATH=/devices/virtual/dawn-fido/port")?;
    w.number(u64::from(e.port), 10, 1, false)?;
    w.bytes(b"/port")?;
    w.number(u64::from(e.port), 10, 1, false)?;
    w.bytes(b"-interface")?;
    w.number(u64::from(e.interface), 10, 1, false)?;
    w.bytes(b"/0003:")?;
    w.number(u64::from(e.vendor), 16, 4, true)?;
    w.bytes(b":")?;
    w.number(u64::from(e.product), 16, 4, true)?;
    w.bytes(b".")?;
    w.number(e.generation, 16, 4, true)?;
    w.bytes(b"/hidraw/hidraw0\0SUBSYSTEM=hidraw\0SEQNUM=")?;
    w.number(e.seq, 10, 1, false)?;
    w.bytes(b"\0DEVNAME=/dev/hidraw0\0MAJOR=")?;
    w.number(u64::from(abi::linux_fido_sysfs::HIDRAW_MAJOR), 10, 1, false)?;
    w.bytes(b"\0MINOR=")?;
    w.number(u64::from(abi::linux_fido_sysfs::HIDRAW_MINOR), 10, 1, false)?;
    w.bytes(b"\0")?;
    let len = w.len;
    let props = (len - 40) as u32;
    let head = out.get_mut(..40)?;
    head.fill(0);
    head[..7].copy_from_slice(b"libudev");
    head[8..12].copy_from_slice(&0xfeed_cafe_u32.to_be_bytes());
    head[12..16].copy_from_slice(&40u32.to_ne_bytes());
    head[16..20].copy_from_slice(&40u32.to_ne_bytes());
    head[20..24].copy_from_slice(&props.to_ne_bytes());
    // systemd 252 uses MurmurHash2("hidraw", seed=0) for its socket filter.
    head[24..28].copy_from_slice(&0xc2ca_f397_u32.to_be_bytes());
    Some(len)
}

/// The SCM_CREDENTIALS message a received packet carries (pid, uid and gid
/// 0: the sender is the kernel's udev, as libudev requires).
pub fn credentials() -> [u8; 32] {
    let mut c = [0u8; 32];
    c[..8].copy_from_slice(&28u64.to_ne_bytes());
    c[8..12].copy_from_slice(&1u32.to_ne_bytes());
    c[12..16].copy_from_slice(&2u32.to_ne_bytes());
    c
}

#[cfg(test)]
mod tests;
