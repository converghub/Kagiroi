pub mod net_socket {
    pub use crate::net::socket::*;
}
pub mod unix_socket {
    use super::{errno_translate, native};
    use crate::fd_registry::FdTarget;
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    use crate::raw_linux_syscall::raw_host_close;
    use crate::{Error, Result};
    use alloc::vec::Vec;
    use libos_common::ipc::channel::{Channels, Refused};
    use libos_common::ipc::fd_table::{FdDescriptorFlags, FdKind};

    pub const MAX_SCM_RIGHTS_COUNT: usize = 1024;

    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    fn raw_host_close(fd: i32) -> Result<()> {
        let result = native(
            abi::syscall::SYS_EXO_CHANNEL_V1,
            [
                wire::OP_RELEASE_RECEIVED_V1 as usize,
                fd as usize,
                0,
                0,
                0,
                0,
            ],
        );
        if result == -abi::errno::EOPNOTSUPP {
            // UnixSocket also backs a non-service guest's local channels.
            return crate::raw_linux_syscall::raw_host_close(fd);
        }
        errno_translate(result).map(drop)
    }

    fn register_raw_host_or_close(raw_fd: i32) -> Result<i32> {
        match crate::fd_registry::register_raw_host(raw_fd) {
            Ok(external_fd) => Ok(external_fd),
            Err(err) => {
                let _ = raw_host_close(raw_fd);
                Err(err)
            }
        }
    }

    // A native service's AF_UNIX socket is a channel end of the Kernel
    // (`abi::channel`, stages U-2 to U-4), as a Linux process's is
    // (`linux_libos`), and its operations are the shared channel API
    // (`libos_common::ipc::channel`): socket makes an end with no right
    // whose flags word says "not connected"; bind puts it under its name's
    // key (the name is taken; a connect to it is refused); listen makes the
    // listener, a one-way channel whose receiving end keeps the queued
    // connections, on the socket's number and publishes its sending end;
    // connect offers a new two-way channel to the name; accept takes one
    // queued end; the transfers are the channel's own operations. Every
    // descriptor these calls name is a channel end (stage U-4): the Kernel
    // serves a service no Linux socket call. A native service's sockets
    // close on exec (it runs none) and its own calls never wait: the flags
    // words it gives the Kernel matter only to a Linux process that
    // receives one. Its wait is an arming of the ends (`arm_readable`).
    use abi::channel as wire;

    const O_RDWR: u32 = 2;
    const O_NONBLOCK: u32 = 0x800;
    /// Bytes queued each way of a connection, and records of a stream.
    const CAPACITY: u64 = 256 * 1024;
    const STREAM_RECORDS: u64 = 64;
    const MAX_OBJECTS: usize = wire::MAX_OBJECTS_V1 as usize;

    const CHANNELS: Channels = Channels(native);

    /// The channel operations of this service, as its other parts use them.
    #[cfg(feature = "linux-compat-server")]
    pub(crate) fn channels() -> Channels {
        CHANNELS
    }

    /// The last refused channel operation's answer, for a service's log.
    static LAST_REFUSAL: core::sync::atomic::AtomicIsize = core::sync::atomic::AtomicIsize::new(0);

    pub fn last_refusal() -> isize {
        LAST_REFUSAL.load(core::sync::atomic::Ordering::Relaxed)
    }

    fn channel_errno<T>(ret: core::result::Result<T, Refused>) -> Result<T> {
        match ret {
            Ok(value) => Ok(value),
            Err(Refused::WouldBlock) => Err(Error::WouldBlock),
            Err(Refused::Errno(errno)) => {
                LAST_REFUSAL.store(errno, core::sync::atomic::Ordering::Relaxed);
                Err(errno_translate(errno).err().unwrap_or(Error::IOError))
            }
        }
    }

    /// The keys native sockets (registry descriptors) were bound under, for
    /// their listen.
    static BOUND: spin::Mutex<[(i32, [u8; wire::MAX_KEY_V1], usize); 16]> =
        spin::Mutex::new([(-1, [0; wire::MAX_KEY_V1], 0); 16]);

    fn bound_key(fd: i32) -> Option<([u8; wire::MAX_KEY_V1], usize)> {
        BOUND
            .lock()
            .iter()
            .find(|(bound, _, _)| *bound == fd)
            .map(|(_, key, len)| (*key, *len))
    }

    fn forget_key(fd: i32) {
        for slot in BOUND.lock().iter_mut().filter(|(bound, _, _)| *bound == fd) {
            slot.0 = -1;
        }
    }

    /// The key of an absolute path outside any files mount (a native
    /// service's names are below `/run`), or of an abstract name.
    fn key_of(kind: u8, name: &[u8]) -> Result<([u8; wire::MAX_KEY_V1], usize)> {
        if name.is_empty() || (kind == wire::KEY_PATH_V1 && (name[0] != b'/' || name.contains(&0)))
        {
            return Err(Error::InvalidArgument);
        }
        let mut key = [0u8; wire::MAX_KEY_V1];
        let len = wire::key_v1(kind, name, &mut key).ok_or(Error::InvalidArgument)?;
        Ok((key, len))
    }

    pub fn socket_stream(nonblock: bool, cloexec: bool) -> Result<i32> {
        socket_stream_with_errno(nonblock, cloexec).map_err(|(err, _ret)| err)
    }

    /// A stream socket not connected yet: a channel end with no right.
    pub fn socket_stream_with_errno(
        nonblock: bool,
        cloexec: bool,
    ) -> core::result::Result<i32, (Error, isize)> {
        let mut word = O_RDWR | wire::WORD_STREAM_V1 | wire::WORD_UNCONNECTED_V1;
        if nonblock {
            word |= O_NONBLOCK;
        }
        let x3 = if cloexec { wire::CREATE_CLOEXEC_V1 } else { 0 };
        let ends = match CHANNELS.create([0, 0], x3, wire::create_words_v1(word, word)) {
            Ok(ends) => ends,
            Err(refused) => {
                let ret = match refused {
                    Refused::Errno(errno) => errno,
                    Refused::WouldBlock => -abi::poll_arm::WOULD_BLOCK_V1,
                };
                return Err((errno_translate(ret).err().unwrap_or(Error::IOError), ret));
            }
        };
        let _ = raw_host_close(ends[1]);
        register_raw_host_or_close(ends[0]).map_err(|err| (err, 0))
    }

    pub fn close(fd: i32) -> Result<()> {
        let raw_fd = match crate::fd_registry::unregister(fd)? {
            FdTarget::RawHost(inner_fd) => inner_fd,
            _ => return Err(Error::InvalidArgument),
        };
        forget_key(fd);
        raw_host_close(raw_fd)
    }

    /// Take `path`: the socket's end is put under its key with no right.
    pub fn bind(fd: i32, path: &str) -> Result<()> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let (key, len) = key_of(wire::KEY_PATH_V1, path.as_bytes())?;
        match CHANNELS.publish(raw_fd, 0, &key[..len]) {
            Err(Refused::Errno(errno)) if errno == -abi::errno::EEXIST => {
                return Err(Error::IOError);
            }
            ret => channel_errno(ret)?,
        }
        let mut bound = BOUND.lock();
        let slot = bound
            .iter_mut()
            .find(|(bound, _, _)| *bound < 0 || *bound == fd)
            .ok_or(Error::IOError)?;
        *slot = (fd, key, len);
        Ok(())
    }

    /// The listener: a one-way channel whose receiving end keeps `backlog`
    /// queued connections (one more, as Linux), takes the socket's place in
    /// the registry (the end that held the name is closed: the name is
    /// free); its sending end is published under the bound key, held by the
    /// entry.
    pub fn listen(fd: i32, backlog: i32) -> Result<()> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let (key, len) = bound_key(fd).ok_or(Error::InvalidArgument)?;
        let word = channel_errno(CHANNELS.query(raw_fd))?.flags as u32;
        let records = (backlog.max(0) as u64 + 1).min(wire::MAX_RECORDS_V1);
        let ours = (word & !wire::WORD_UNCONNECTED_V1) | wire::WORD_LISTENING_V1;
        let theirs = O_RDWR | (word & wire::WORD_TYPE_MASK_V1);
        let ends = channel_errno(CHANNELS.create(
            [(records * 112).max(512), 0],
            wire::RIGHT_RECV_V1
                | wire::RIGHT_SEND_V1 << 2
                | wire::CREATE_CLOEXEC_V1
                | records << wire::RECORDS_SHIFT_V1,
            wire::create_words_v1(ours, theirs),
        ))?;
        let old = match crate::fd_registry::rebind_raw_host(fd, ends[0]) {
            Ok(old) => old,
            Err(err) => {
                let _ = raw_host_close(ends[0]);
                let _ = raw_host_close(ends[1]);
                return Err(err);
            }
        };
        let _ = raw_host_close(old);
        let published = CHANNELS.publish(
            ends[0],
            wire::RIGHT_SEND_V1 | wire::PUBLISH_PEER_V1 | wire::PUBLISH_HOLD_V1,
            &key[..len],
        );
        let _ = raw_host_close(ends[1]);
        match published {
            Err(Refused::Errno(errno)) if errno == -abi::errno::EEXIST => Err(Error::IOError),
            ret => channel_errno(ret),
        }
    }

    /// Offer a new connection to the name `key`: its end replaces the
    /// socket's number.
    fn offer(fd: i32, key: &[u8]) -> Result<()> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let word = channel_errno(CHANNELS.query(raw_fd))?.flags as u32;
        if word & wire::WORD_UNCONNECTED_V1 == 0 {
            return Err(Error::InvalidArgument);
        }
        let type_word = word & wire::WORD_TYPE_MASK_V1;
        let request = wire::OfferV1 {
            capacity: [CAPACITY, CAPACITY],
            records: STREAM_RECORDS,
            flags: wire::CREATE_CLOEXEC_V1,
            words: wire::create_words_v1(
                O_RDWR | (word & O_NONBLOCK) | type_word,
                O_RDWR | type_word,
            ),
            number: raw_fd as u64 + 1,
            bytes: 0,
            length: 0,
        };
        match CHANNELS.offer(key, &request) {
            Ok(_) => Ok(()),
            Err(Refused::Errno(errno))
                if errno == -abi::errno::ENOENT || errno == -abi::errno::EPIPE =>
            {
                Err(Error::NotFound)
            }
            ret => channel_errno(ret).map(drop),
        }
    }

    pub fn connect(fd: i32, path: &str) -> Result<()> {
        let (key, len) = key_of(wire::KEY_PATH_V1, path.as_bytes())?;
        offer(fd, &key[..len])
    }

    /// Linux abstract names start with NUL and have an explicit byte length.
    /// They exist only while the owning socket is open and have no VFS entry.
    pub fn connect_abstract(fd: i32, name: &[u8]) -> Result<()> {
        if name.is_empty() || name.len() > 107 {
            return Err(Error::InvalidArgument);
        }
        let (key, len) = key_of(wire::KEY_ABSTRACT_V1, name)?;
        offer(fd, &key[..len])
    }

    /// One queued connection's end; `WouldBlock` when none is queued. The
    /// native service's own calls never wait (`nonblock` changes nothing).
    pub fn accept(fd: i32, _nonblock: bool, cloexec: bool) -> Result<i32> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let mut name = [0u8; 1 + wire::MAX_NAME_V1];
        let mut flags = wire::RECV_TRUNCATE_V1;
        if cloexec {
            flags |= wire::RECV_CLOEXEC_V1;
        }
        loop {
            let got = channel_errno(CHANNELS.recv::<1>(raw_fd, &mut name, flags))?;
            if got.info.objects == 1 && got.numbers[0] >= 0 {
                return register_raw_host_or_close(got.numbers[0]);
            }
            // A record with no connection is skipped; no record is the end.
            if got.info.flags & wire::RECV_RECORD_V1 == 0 {
                return Err(Error::InvalidArgument);
            }
        }
    }

    /// The peer end's creator, as the Kernel stamped it.
    pub fn getsockopt_peercred(fd: i32) -> Result<(u32, u32, u32)> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let info = channel_errno(CHANNELS.query(raw_fd))?;
        Ok((info.peer_pid, info.peer_uid, info.peer_gid))
    }

    /// A channel end's shutdown narrows its rights.
    pub fn shutdown(fd: i32, how: i32) -> Result<()> {
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let keep = match how {
            0 => wire::RIGHT_SEND_V1,
            1 => wire::RIGHT_RECV_V1,
            2 => 0,
            _ => return Err(Error::InvalidArgument),
        };
        channel_errno(CHANNELS.narrow(raw_fd, keep))
    }

    pub fn send(fd: i32, bytes: &[u8]) -> Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        channel_errno(CHANNELS.send(raw_fd, bytes, 0, &[]))
    }

    /// Receives what is there, without waiting for more (the channel never
    /// waits): `WouldBlock` when nothing is queued and a peer may send, zero
    /// at end of file (no sender is left).
    pub fn recv(fd: i32, out: &mut [u8]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        channel_errno(CHANNELS.recv::<0>(raw_fd, out, 0)).map(|got| got.count)
    }

    /// Enroll the calling thread on the registry descriptors `fds` for input
    /// (`abi::poll_arm`): a send to one, a connection queued on a listener
    /// or a hang-up then sets the WaitSet bits `abi::poll_arm::WAKE_BITS_V1`
    /// until the next arming. Returns how many are ready now (then nothing
    /// is enrolled); zero when the thread is enrolled.
    pub fn arm_readable(fds: &[i32]) -> Result<usize> {
        let mut ends = Vec::new();
        ends.try_reserve_exact(fds.len())
            .map_err(|_| Error::IOError)?;
        for fd in fds {
            if let Ok(raw_fd) = crate::fd_registry::raw_host_or_stdio_fd(*fd) {
                ends.push(raw_fd);
            }
        }
        channel_errno(CHANNELS.arm_readable(&ends))
    }

    /// Two connected stream sockets: a two-way channel of the Kernel
    /// (stage U-2, `abi::channel`) whose ends carry the AF_UNIX stream word,
    /// so a Linux process that receives one treats it as a socket. Unlike a
    /// native pair, an end can be passed to another process.
    pub fn socketpair_stream() -> Result<(i32, i32)> {
        let x3 = wire::RIGHTS_V1
            | wire::RIGHTS_V1 << 2
            | wire::CREATE_CLOEXEC_V1
            | STREAM_RECORDS << wire::RECORDS_SHIFT_V1;
        let end = O_RDWR | wire::WORD_STREAM_V1;
        let pair = channel_errno(CHANNELS.create(
            [CAPACITY, CAPACITY],
            x3,
            wire::create_words_v1(end, end),
        ))?;
        let ours = register_raw_host_or_close(pair[0]).inspect_err(|_| {
            let _ = raw_host_close(pair[1]);
        })?;
        let theirs = register_raw_host_or_close(pair[1]).inspect_err(|_| {
            let _ = close(ours);
        })?;
        Ok((ours, theirs))
    }

    /// Receives what is there, without waiting for more (end of file: no
    /// sender is left).
    pub fn recv_nowait(fd: i32, out: &mut [u8]) -> Result<usize> {
        recv(fd, out)
    }

    /// Writes to the end of a pipe another process passed, what it takes now.
    /// A Linux pipe is a channel end (stage U-1, `abi::channel`): its bytes
    /// are sent with the channel's own operation, which never waits (what
    /// does not fit now is `WouldBlock`). The Kernel serves a service no
    /// other write to a passed descriptor.
    pub fn write_pipe(fd: i32, bytes: &[u8]) -> Result<usize> {
        if bytes.is_empty() {
            return Ok(0);
        }
        let raw = crate::fd_registry::raw_host_fd(fd)?;
        channel_errno(CHANNELS.send(raw, bytes, 0, &[]))
    }

    /// Map the delivered pool read-only. Its receiver chooses the address,
    /// the channel owner validates the held object and its extent.
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub fn map_received(fd: i32, bytes: usize) -> Result<usize> {
        let raw = crate::fd_registry::raw_host_fd(fd)?;
        map_received_with(
            raw,
            bytes,
            native,
            |len| unsafe {
                super::linux_abi_syscall6(
                    libos_common::SYS_MMAP,
                    0,
                    len,
                    0,
                    (super::linux_mmap::MAP_PRIVATE | super::linux_mmap::MAP_ANONYMOUS) as usize,
                    usize::MAX,
                    0,
                )
            },
            |addr, len| {
                // This reservation never became a shared mapping.
                let _ =
                    unsafe { super::linux_abi_syscall3(libos_common::SYS_MUNMAP, addr, len, 0) };
            },
        )
    }

    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    pub fn map_received(fd: i32, bytes: usize) -> Result<usize> {
        use super::linux_mmap::{MAP_SHARED, PROT_READ, mmap};
        mmap(0, bytes, PROT_READ, MAP_SHARED, fd, 0)
    }

    #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
    fn map_received_with(
        raw: i32,
        bytes: usize,
        call: impl FnOnce(usize, [usize; 6]) -> isize,
        reserve: impl FnOnce(usize) -> isize,
        release: impl FnOnce(usize, usize),
    ) -> Result<usize> {
        if bytes == 0 || raw < 0 {
            return Err(Error::InvalidArgument);
        }
        let addr = errno_translate(reserve(bytes))?;
        let mapped = errno_translate(call(
            abi::syscall::SYS_EXO_CHANNEL_V1,
            [
                wire::OP_MAP_RECEIVED_V1 as usize,
                raw as usize,
                addr,
                bytes,
                0,
                0,
            ],
        ));
        if mapped.is_err() {
            release(addr, bytes);
        }
        mapped
    }

    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    pub use super::linux_mmap::munmap as unmap_received;

    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    pub fn unmap_received(addr: usize, len: usize) -> Result<()> {
        errno_translate(native(
            abi::syscall::SYS_EXO_CHANNEL_V1,
            [wire::OP_UNMAP_RECEIVED_V1 as usize, addr, len, 0, 0, 0],
        ))
        .map(drop)
    }

    #[test]
    fn channel_mapping_rolls_back_only_an_unadopted_reservation() {
        for (reserve, reply) in [
            (4096, 4096),
            (4096, -abi::errno::EACCES),
            (4096, -abi::errno::EOPNOTSUPP),
            (-abi::errno::ENOMEM, 0),
        ] {
            let mut mapped = false;
            let mut released = false;
            let result = map_received_with(
                15,
                113,
                |nr, words| {
                    assert_eq!(nr, abi::syscall::SYS_EXO_CHANNEL_V1);
                    assert_eq!(
                        words,
                        [wire::OP_MAP_RECEIVED_V1 as usize, 15, 4096, 113, 0, 0]
                    );
                    mapped = true;
                    reply
                },
                |len| {
                    assert_eq!(len, 113);
                    reserve
                },
                |at, len| {
                    assert_eq!((at, len), (4096, 113));
                    released = true;
                },
            );
            assert_eq!(mapped, reserve > 0);
            assert_eq!(released, mapped && reply < 0);
            assert_eq!(result.ok(), (mapped && reply > 0).then_some(4096));
        }
    }

    /// Open immutable boot data for transfer over a local socket.
    pub fn open_shared_data(path: &core::ffi::CStr) -> Result<i32> {
        let path = path.to_str().map_err(|_| Error::InvalidArgument)?;
        let file = super::linux_fs::KernelRootfsFile::open(path)?.facts();
        if file.archive_member == 0 {
            return Err(Error::InvalidArgument);
        }
        let request = abi::boot_view::open_export_v1(file.archive_member, &file.content_digest);
        let raw = native(
            abi::syscall::SYS_EXO_BOOT_VIEW_V1,
            request.map(|word| word as usize),
        );
        errno_translate(raw).and_then(|fd| register_raw_host_or_close(fd as i32))
    }

    /// The bytes and the descriptors as one record of the channel end `fd`
    /// (a native local socket keeps its own transfer).
    pub fn sendmsg_with_fds(fd: i32, bytes: &[u8], fds: &[i32]) -> Result<usize> {
        if bytes.is_empty() && !fds.is_empty() {
            return Err(Error::InvalidArgument);
        }
        if fds.len() > MAX_SCM_RIGHTS_COUNT {
            return Err(Error::InvalidArgument);
        }
        if crate::fd_metadata(fd)
            .map(|meta| meta.kind == FdKind::LocalSocket)
            .unwrap_or(false)
        {
            return crate::native_sendmsg_with_fds(fd, bytes, fds);
        }
        if fds.len() > MAX_OBJECTS {
            return Err(Error::InvalidArgument);
        }
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let mut objects = [0i32; MAX_OBJECTS];
        for (slot, fd_value) in objects.iter_mut().zip(fds) {
            *slot = crate::fd_registry::raw_host_fd(*fd_value)?;
        }
        channel_errno(CHANNELS.send(raw_fd, bytes, 0, &objects[..fds.len()]))
    }

    pub fn recvmsg_with_fds(
        fd: i32,
        out: &mut [u8],
        max_fds: usize,
        cmsg_cloexec: bool,
    ) -> Result<(usize, Vec<i32>)> {
        recvmsg_with_fds_flags(fd, out, max_fds, cmsg_cloexec, false)
    }

    /// One record's bytes and the descriptors sent with them (a record never
    /// runs into the next) from the channel end `fd`; a native local socket
    /// keeps its own transfer. The channel never waits (`dontwait` changes
    /// nothing for it).
    pub fn recvmsg_with_fds_flags(
        fd: i32,
        out: &mut [u8],
        max_fds: usize,
        cmsg_cloexec: bool,
        dontwait: bool,
    ) -> Result<(usize, Vec<i32>)> {
        if crate::fd_metadata(fd)
            .map(|meta| meta.kind == FdKind::LocalSocket)
            .unwrap_or(false)
        {
            if dontwait {
                return Err(Error::InvalidArgument);
            }
            let descriptor_flags = if cmsg_cloexec {
                FdDescriptorFlags::CLOEXEC
            } else {
                FdDescriptorFlags::EMPTY
            };
            return crate::native_recvmsg_with_fds(fd, out, max_fds, descriptor_flags);
        }
        let raw_fd = crate::fd_registry::raw_host_or_stdio_fd(fd)?;
        let mut flags = 0;
        if cmsg_cloexec {
            flags |= wire::RECV_CLOEXEC_V1;
        }
        // The room for objects: received beyond `max_fds` are released by
        // the Kernel (`RECV_DROPPED_V1`).
        let got = channel_errno(CHANNELS.recv::<MAX_OBJECTS>(raw_fd, out, flags))?;
        let room = max_fds.min(MAX_OBJECTS);
        let received = (got.info.objects as usize).min(MAX_OBJECTS);
        let raw_fds = &got.numbers[..received];
        if got.info.flags & wire::RECV_DROPPED_V1 != 0 || received > room {
            close_raw_fds(raw_fds);
            return Err(Error::IOError);
        }
        let mut fds = Vec::with_capacity(raw_fds.len());
        for (idx, raw) in raw_fds.iter().copied().enumerate() {
            match crate::fd_registry::register_raw_host(raw) {
                Ok(external_fd) => fds.push(external_fd),
                Err(err) => {
                    for external_fd in fds.drain(..) {
                        let _ = close(external_fd);
                    }
                    close_raw_fds(&raw_fds[idx..]);
                    return Err(err);
                }
            }
        }
        Ok((got.count, fds))
    }

    fn close_raw_fds(raw_fds: &[i32]) {
        for raw_fd in raw_fds.iter().copied() {
            let _ = raw_host_close(raw_fd);
        }
    }
}

/// Linux syscall backed minimal FS helpers (kernel compat FS).
///
/// Note: `linux_compat::posix` は Kagiroi-native の `global_fs` を対象にするのに対して、
/// ここはカーネル側 Linux 互換 syscall (`openat/read/close`) を直叩きして initramfs などを読む用途。
pub mod linux_fs {
    use super::{
        errno_translate, kagiroi_exo_syscall6, linux_abi_syscall1, linux_abi_syscall3,
        linux_abi_syscall4,
    };
    use crate::raw_linux_syscall::{NR_CLOSE, NR_OPENAT, NR_PREAD64, NR_READ};
    use crate::{Error, Result};
    use abi::syscall::SYS_EXO_ROOTFS_READ_AT;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

    const AT_FDCWD: i64 = -100;
    const O_RDONLY: u32 = 0;
    const PROCFS_OPEN_DIAG_LIMIT: usize = 8;
    const PROCFS_READ_ALL_DIAG_LIMIT: usize = 8;
    const PROCFS_READ_DIAG_LIMIT: usize = 8;
    const PROCFS_READ_DIAG_ITER_LIMIT: usize = 2;
    const PROCFS_READ_DIAG_DISABLED_FD: usize = usize::MAX;

    static PROCFS_OPEN_DIAG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static PROCFS_READ_ALL_DIAG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static PROCFS_READ_DIAG_COUNT: AtomicUsize = AtomicUsize::new(0);
    static PROCFS_READ_DIAG_FD: AtomicUsize = AtomicUsize::new(PROCFS_READ_DIAG_DISABLED_FD);
    const OPEN_PATH_MAX: usize = 4096;
    const READ_ALL_CHUNK_SIZE: usize = 4096;

    #[inline(always)]
    fn should_diag_procfs(path: &str, counter: &AtomicUsize, limit: usize) -> bool {
        if !path.starts_with("/proc/") {
            return false;
        }
        counter.fetch_add(1, AtomicOrdering::Relaxed) < limit
    }

    #[inline(always)]
    fn should_diag_rootfs_open(path: &str) -> bool {
        matches!(
            path,
            "/bin/bash"
                | "/usr/bin/python3.11"
                | "/usr/bin/gtk4-demo"
                | "/lib/ld-linux-aarch64.so.1"
                | "/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1"
                | "/usr/lib/ld-linux-aarch64.so.1"
                | "/usr/lib/aarch64-linux-gnu/ld-linux-aarch64.so.1"
        )
    }

    #[inline(always)]
    fn enable_procfs_read_diag(fd: i32, enabled: bool) {
        if enabled {
            PROCFS_READ_DIAG_FD.store(fd as usize, AtomicOrdering::Relaxed);
        }
    }

    fn kernel_rootfs_path(path: &str) -> Result<&str> {
        let path = path.trim();
        if path.is_empty() || path.len() > OPEN_PATH_MAX || path.as_bytes().contains(&0) {
            return Err(Error::InvalidArgument);
        }
        Ok(path)
    }

    /// A snapshot of native global-view file facts, not a descriptor or a
    /// grant. Every window is checked against the same digest by the kernel.
    pub struct KernelRootfsFile<'a> {
        path: &'a str,
        facts: abi::rootfs::MetadataValuesV2,
    }

    impl<'a> KernelRootfsFile<'a> {
        pub fn open(path: &'a str) -> Result<Self> {
            let path = kernel_rootfs_path(path)?;
            let mut bytes = [0; abi::rootfs::METADATA_BYTES_V2];
            let ret = unsafe {
                kagiroi_exo_syscall6(
                    abi::syscall::SYS_EXO_ROOTFS_METADATA_V1,
                    path.as_ptr() as usize,
                    path.len(),
                    bytes.as_mut_ptr() as usize,
                    bytes.len(),
                    0,
                    0,
                )
            };
            if errno_translate(ret)? != 0 {
                return Err(Error::IOError);
            }
            let facts = abi::rootfs::MetadataV2::decode(&bytes)
                .map_err(|_| Error::IOError)?
                .values();
            if facts.view != abi::rootfs::GLOBAL_VIEW_V1 || facts.kind != abi::rootfs::KIND_FILE_V1
            {
                return Err(Error::InvalidArgument);
            }
            Ok(Self { path, facts })
        }

        pub fn facts(&self) -> abi::rootfs::MetadataValuesV2 {
            self.facts
        }

        pub fn read_at(&self, offset: usize, out: &mut [u8]) -> Result<usize> {
            rootfs_read_snapshot(self.path, self.facts, offset, out)
        }
    }

    /// One native global-view read. Readers making several calls should
    /// retain a single KernelRootfsFile instead of refreshing the digest.
    pub fn rootfs_read_at(path: &str, offset: usize, out: &mut [u8]) -> Result<usize> {
        let path = kernel_rootfs_path(path)?;
        if out.is_empty() {
            return Ok(0);
        }
        KernelRootfsFile::open(path)?.read_at(offset, out)
    }

    /// Read within the snapshot selected by a global-view metadata query.
    pub fn rootfs_read_snapshot(
        path: &str,
        facts: abi::rootfs::MetadataValuesV2,
        offset: usize,
        out: &mut [u8],
    ) -> Result<usize> {
        if facts.view != abi::rootfs::GLOBAL_VIEW_V1 || facts.kind != abi::rootfs::KIND_FILE_V1 {
            return Err(Error::InvalidArgument);
        }
        let take = out.len().min(abi::rootfs::MAX_READ_BYTES);
        let out = &mut out[..take];
        if facts.archive_member != 0 {
            return rootfs_read_archive_member_bound(
                facts.archive_member,
                &facts.content_digest,
                offset,
                out,
            );
        }
        let path = kernel_rootfs_path(path)?;
        rootfs_read_bound(
            [path.as_ptr() as usize, path.len()],
            &facts.content_digest,
            offset,
            out,
            abi::rootfs::READ_GLOBAL_BOUND_MODE_V1,
        )
    }

    /// Read the immutable catalog coordinate returned in rootfs metadata.
    pub fn rootfs_read_archive_member_bound(
        member: u32,
        digest: &[u8; 32],
        offset: usize,
        out: &mut [u8],
    ) -> Result<usize> {
        if member == 0 {
            return Err(Error::InvalidArgument);
        }
        rootfs_read_bound(
            [member as usize, 0],
            digest,
            offset,
            out,
            abi::rootfs::READ_ARCHIVE_MEMBER_MODE_V2,
        )
    }

    fn rootfs_read_bound(
        [name_or_member, name_len]: [usize; 2],
        digest: &[u8; 32],
        offset: usize,
        out: &mut [u8],
        mode: u64,
    ) -> Result<usize> {
        read_with_digest(out, digest, |buf| {
            let ret = unsafe {
                kagiroi_exo_syscall6(
                    SYS_EXO_ROOTFS_READ_AT,
                    name_or_member,
                    name_len,
                    offset,
                    buf.as_mut_ptr() as usize,
                    buf.len(),
                    mode as usize,
                )
            };
            errno_translate(ret)
        })
    }

    /// Preserve the caller's prefix on refusal and the unread tail on a
    /// short transfer, even though the wire borrows the first 32 bytes.
    pub(super) fn read_with_digest(
        out: &mut [u8],
        digest: &[u8; 32],
        read: impl FnOnce(&mut [u8]) -> Result<usize>,
    ) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if out.len() < digest.len() {
            let mut window = *digest;
            let n = read(&mut window)?;
            if n > window.len() {
                return Err(Error::IOError);
            }
            let n = n.min(out.len());
            out[..n].copy_from_slice(&window[..n]);
            return Ok(n);
        }
        let mut original = [0; 32];
        original.copy_from_slice(&out[..digest.len()]);
        out[..digest.len()].copy_from_slice(digest);
        let result = read(out).and_then(|n| (n <= out.len()).then_some(n).ok_or(Error::IOError));
        let replaced = result.as_ref().copied().unwrap_or(0).min(digest.len());
        out[replaced..digest.len()].copy_from_slice(&original[replaced..]);
        result
    }

    #[inline(always)]
    fn disable_procfs_read_diag(fd: i32, enabled: bool) {
        if enabled {
            let _ = PROCFS_READ_DIAG_FD.compare_exchange(
                fd as usize,
                PROCFS_READ_DIAG_DISABLED_FD,
                AtomicOrdering::Relaxed,
                AtomicOrdering::Relaxed,
            );
        }
    }

    #[inline(always)]
    fn should_diag_procfs_read(fd: i32) -> bool {
        if PROCFS_READ_DIAG_FD.load(AtomicOrdering::Relaxed) != fd as usize {
            return false;
        }
        PROCFS_READ_DIAG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) < PROCFS_READ_DIAG_LIMIT
    }

    pub fn open_readonly(path: &str) -> Result<i32> {
        let clean = path.trim();
        if clean.is_empty() || clean.as_bytes().contains(&0) {
            return Err(Error::InvalidArgument);
        }
        if clean.len() + 1 > OPEN_PATH_MAX {
            return Err(Error::InvalidArgument);
        }
        let diag = should_diag_procfs(clean, &PROCFS_OPEN_DIAG_COUNT, PROCFS_OPEN_DIAG_LIMIT);
        if diag {
            serial_println!("[FSDBG] procfs_open_enter path={}", clean);
        }
        let mut buf = [0u8; OPEN_PATH_MAX];
        let copy_len = clean.len();
        buf[..copy_len].copy_from_slice(clean.as_bytes());
        buf[copy_len] = 0;
        let ret = unsafe {
            linux_abi_syscall4(
                NR_OPENAT,
                AT_FDCWD as usize,
                buf.as_ptr() as usize,
                O_RDONLY as usize,
                0,
            )
        };
        if should_diag_rootfs_open(clean) {
            if ret < 0 {
                serial_println!("[FSDBG] rootfs_open_raw_err path={} ret={}", clean, ret);
            } else {
                serial_println!("[FSDBG] rootfs_open_raw_ok path={} fd={}", clean, ret);
            }
        }
        match errno_translate(ret).map(|fd| fd as i32) {
            Ok(fd) => {
                if diag {
                    serial_println!("[FSDBG] procfs_open_ok path={} fd={}", clean, fd);
                }
                Ok(fd)
            }
            Err(err) => {
                if should_diag_rootfs_open(clean) {
                    serial_println!("[FSDBG] rootfs_open_err path={} err={:?}", clean, err);
                }
                if diag {
                    serial_println!("[FSDBG] procfs_open_err path={} err={:?}", clean, err);
                }
                Err(err)
            }
        }
    }

    pub fn read(fd: i32, out: &mut [u8]) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let diag = should_diag_procfs_read(fd);
        if diag {
            serial_println!("[FSDBG] procfs_read_enter fd={} len={}", fd, out.len());
            serial_println!(
                "[FSDBG] procfs_read_before_syscall fd={} len={}",
                fd,
                out.len()
            );
        }
        let ret = unsafe {
            linux_abi_syscall3(NR_READ, fd as usize, out.as_mut_ptr() as usize, out.len())
        };
        if diag {
            serial_println!("[FSDBG] procfs_read_after_raw fd={} ret={}", fd, ret);
        }
        match errno_translate(ret) {
            Ok(n) => {
                if diag {
                    serial_println!("[FSDBG] procfs_read_ok fd={} n={}", fd, n);
                }
                Ok(n)
            }
            Err(err) => {
                if diag {
                    serial_println!("[FSDBG] procfs_read_err fd={} err={:?}", fd, err);
                }
                Err(err)
            }
        }
    }

    pub fn pread(fd: i32, out: &mut [u8], offset: usize) -> Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let ret = unsafe {
            linux_abi_syscall4(
                NR_PREAD64,
                fd as usize,
                out.as_mut_ptr() as usize,
                out.len(),
                offset,
            )
        };
        errno_translate(ret)
    }

    pub fn close(fd: i32) -> Result<()> {
        let ret = unsafe { linux_abi_syscall1(NR_CLOSE, fd as usize) };
        errno_translate(ret).map(|_| ())
    }

    pub fn read_at(path: &str, offset: usize, out: &mut [u8]) -> Result<usize> {
        let fd = open_readonly(path)?;
        let ret = pread(fd, out, offset);
        let _ = close(fd);
        ret
    }

    pub fn read_all(path: &str) -> Result<Vec<u8>> {
        let diag = should_diag_procfs(
            path,
            &PROCFS_READ_ALL_DIAG_COUNT,
            PROCFS_READ_ALL_DIAG_LIMIT,
        );
        if diag {
            serial_println!("[FSDBG] procfs_read_all_enter path={}", path);
        }
        let fd = open_readonly(path)?;
        if diag {
            serial_println!("[FSDBG] procfs_read_all_after_open path={} fd={}", path, fd);
        }
        enable_procfs_read_diag(fd, diag);
        let mut out = Vec::new();
        let mut buf = [0u8; READ_ALL_CHUNK_SIZE];
        let mut iter = 0usize;
        loop {
            match read(fd, buf.as_mut_slice()) {
                Ok(0) => {
                    if diag && iter < PROCFS_READ_DIAG_ITER_LIMIT {
                        serial_println!(
                            "[FSDBG] procfs_read_all_read path={} fd={} iter={} n=0",
                            path,
                            fd,
                            iter
                        );
                    }
                    break;
                }
                Ok(n) => {
                    if diag && iter < PROCFS_READ_DIAG_ITER_LIMIT {
                        serial_println!(
                            "[FSDBG] procfs_read_all_read path={} fd={} iter={} n={}",
                            path,
                            fd,
                            iter,
                            n
                        );
                    }
                    out.extend_from_slice(&buf[..n]);
                }
                Err(err) => {
                    if diag {
                        serial_println!(
                            "[FSDBG] procfs_read_all_read_err path={} fd={} iter={} err={:?}",
                            path,
                            fd,
                            iter,
                            err
                        );
                    }
                    if let Err(close_err) = close(fd) {
                        if diag {
                            serial_println!(
                                "[FSDBG] procfs_read_all_close_err path={} fd={} phase=cleanup err={:?}",
                                path,
                                fd,
                                close_err
                            );
                        }
                    }
                    disable_procfs_read_diag(fd, diag);
                    return Err(err);
                }
            }
            iter = iter.saturating_add(1);
        }
        if let Err(err) = close(fd) {
            if diag {
                serial_println!(
                    "[FSDBG] procfs_read_all_close_err path={} fd={} phase=final err={:?}",
                    path,
                    fd,
                    err
                );
            }
            disable_procfs_read_diag(fd, diag);
            return Err(err);
        }
        if diag {
            serial_println!(
                "[FSDBG] procfs_read_all_ok path={} fd={} bytes={} reads={}",
                path,
                fd,
                out.len(),
                iter
            );
        }
        disable_procfs_read_diag(fd, diag);
        Ok(out)
    }
}
pub mod proc_ipc {
    pub use libos_common::proc_ipc::*;
}

/// Linux syscall backed mmap helpers (kernel Linux-compat layer).
///
/// Note: `linux_compat::sys_mmap` は Kagiroi-native の `SYS_MMAP` (匿名 mmap) であり、
/// ここは Linux 互換 syscall (`mmap/munmap`) を直叩きして memfd/shm などの fd-backed mmap を行う用途。
pub mod linux_mmap {
    use super::{errno_translate, linux_abi_syscall3, linux_abi_syscall6};
    use crate::fd_registry::FdTarget;
    use crate::raw_linux_syscall::{NR_MMAP, NR_MUNMAP};
    use crate::{Error, Result};

    pub const PROT_NONE: i32 = 0;
    pub const PROT_READ: i32 = 0x1;
    pub const PROT_WRITE: i32 = 0x2;
    pub const PROT_EXEC: i32 = 0x4;

    pub const MAP_SHARED: i32 = 0x01;
    pub const MAP_PRIVATE: i32 = 0x02;
    pub const MAP_FIXED: i32 = 0x10;
    pub const MAP_ANONYMOUS: i32 = 0x20;

    pub fn mmap(
        addr: usize,
        len: usize,
        prot: i32,
        flags: i32,
        fd: i32,
        offset: usize,
    ) -> Result<usize> {
        if len == 0 {
            return Err(Error::InvalidArgument);
        }
        let syscall_fd = if (flags & MAP_ANONYMOUS) != 0 {
            fd
        } else {
            match crate::fd_registry::resolve(fd)? {
                FdTarget::RawHost(raw_fd) => raw_fd,
                FdTarget::NativeIpc(_) | FdTarget::Fs(_) | FdTarget::Stdio(_) => {
                    return Err(Error::InvalidArgument);
                }
            }
        };
        // The Kernel maps a Linux range only where its caller names it
        // (stage B3 bundle 2): without an address, the range the native
        // placement reserves is named in the fixed form.
        #[cfg(target_os = "none")]
        if addr == 0 && (flags & MAP_FIXED) == 0 {
            let reserved = unsafe {
                linux_abi_syscall6(
                    libos_common::SYS_MMAP,
                    0,
                    len,
                    PROT_NONE as usize,
                    (MAP_PRIVATE | MAP_ANONYMOUS) as usize,
                    usize::MAX,
                    0,
                )
            };
            let at = errno_translate(reserved)?;
            let ret = unsafe {
                linux_abi_syscall6(
                    NR_MMAP,
                    at,
                    len,
                    prot as usize,
                    (flags | MAP_FIXED) as usize,
                    syscall_fd as usize,
                    offset,
                )
            };
            let mapped = errno_translate(ret);
            if mapped.is_err() {
                let _ = unsafe { linux_abi_syscall3(NR_MUNMAP, at, len, 0) };
            }
            return mapped;
        }
        let ret = unsafe {
            linux_abi_syscall6(
                NR_MMAP,
                addr,
                len,
                prot as usize,
                flags as usize,
                syscall_fd as usize,
                offset,
            )
        };
        errno_translate(ret)
    }

    pub fn munmap(addr: usize, len: usize) -> Result<()> {
        if addr == 0 || len == 0 {
            return Err(Error::InvalidArgument);
        }
        let ret = unsafe { linux_abi_syscall3(NR_MUNMAP, addr, len, 0) };
        errno_translate(ret).map(|_| ())
    }
}
pub mod storage_client {
    pub use crate::storage::client::*;
}
pub mod storage_dev {
    pub use crate::storage::device::*;
}
pub mod storage_log {
    pub use crate::storage::log::*;
}
mod storage_shm_queue {
    pub(crate) use crate::storage::shm_queue::*;
}
pub mod unified_log {
    pub use crate::storage::unified_log::*;
}
pub mod wait {
    pub use crate::storage::wait::*;
}

pub use crate::storage::device::{
    DEFAULT_STORAGE_CAPACITY, StorageBlockDevice, mount_global_logfs, unmount_global_logfs,
};
pub use crate::storage::wait::{cooperate, wait};

use crate::arch::{
    kagiroi_exo_syscall0, kagiroi_exo_syscall1, kagiroi_exo_syscall3, kagiroi_exo_syscall4,
    kagiroi_exo_syscall6, linux_abi_syscall0, linux_abi_syscall1, linux_abi_syscall3,
    linux_abi_syscall4, linux_abi_syscall6,
};
use abi::{
    capability::{CapabilityDomain, ClaimDispositionV1, ClaimReceiptV1},
    errno::{EACCES, EAGAIN, EINVAL, ENOENT, EPERM},
    storage::StorageWaitResumeSlot,
};
use alloc::format;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering as AtomicOrdering};
use core::{fmt, panic::Location};
use libos_common::bootinfo::{BootInfo, bootinfo_base};
use libos_common::{
    Error, Result, SYS_EXO_ABORT, SYS_EXO_BIND_IRQ, SYS_EXO_CLAIM, SYS_EXO_GRANT, SYS_EXO_PAGE_MAP,
    SYS_EXO_REGISTER_DMA_V2, SYS_EXO_REVOKE, SYS_EXO_SET_PGFAULT,
    cap::{Capability, Perm},
    io::PortWidth,
};

pub use storage_client::ResumeContext;

pub fn register_raw_host_fd(fd: i32) -> Result<i32> {
    crate::fd_registry::register_raw_host(fd)
}

pub fn raw_host_fd(fd: i32) -> Result<i32> {
    crate::fd_registry::raw_host_fd(fd)
}

#[cfg(target_os = "linux")]
pub fn set_raw_host_registration_failpoint_for_test(failures: usize) {
    crate::fd_registry::set_raw_host_register_failpoint_for_test(failures)
}

pub(crate) fn serial_println_fmt(args: fmt::Arguments<'_>) {
    struct FixedBuf {
        buf: [u8; 768],
        len: usize,
    }

    impl FixedBuf {
        fn new() -> Self {
            Self {
                buf: [0u8; 768],
                len: 0,
            }
        }

        fn as_bytes(&self) -> &[u8] {
            &self.buf[..self.len]
        }
    }

    impl fmt::Write for FixedBuf {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            if s.is_empty() {
                return Ok(());
            }
            let remaining = self.buf.len().saturating_sub(self.len);
            if remaining == 0 {
                return Ok(());
            }
            let bytes = s.as_bytes();
            let copy_len = core::cmp::min(remaining, bytes.len());
            self.buf[self.len..self.len + copy_len].copy_from_slice(&bytes[..copy_len]);
            self.len += copy_len;
            Ok(())
        }
    }

    let mut line = FixedBuf::new();
    if fmt::write(&mut line, args).is_err() {
        return;
    }
    let _ = unified_log::emit_serial_line_bytes(line.as_bytes());
}

static EXO_SET_RESUME_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
const EXO_SET_RESUME_LOG_LIMIT: usize = 64;
static EXO_SET_RESUME_VERSION: AtomicUsize = AtomicUsize::new(0);
const COMPLETION_PUSH_RESULT_LIMIT: usize = 128;
pub(crate) static STORAGE_IPC_SUBMIT_RETURN_COUNT: AtomicU64 = AtomicU64::new(0);
static STORAGE_IPC_SUBMIT_QUIET_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn storage_ipc_submit_quiet_counter() -> u64 {
    STORAGE_IPC_SUBMIT_QUIET_COUNT.load(AtomicOrdering::Relaxed)
}

// IPC fd table is initialized lazily by ipc_init.

/// エラーコードをResultに変換
#[inline(always)]
pub(crate) fn errno_translate(ret: isize) -> Result<usize> {
    if ret >= 0 {
        return Ok(ret as usize);
    }
    if ret >= -4095 {
        let code = -ret;
        return match code {
            EPERM | EACCES => Err(Error::PermissionDenied),
            ENOENT => Err(Error::NotFound),
            EINVAL => Err(Error::InvalidArgument),
            EAGAIN => Err(Error::WouldBlock),
            _ => Err(Error::IOError),
        };
    }
    Err(Error::IOError)
}

/// Wall-clock time (`CLOCK_REALTIME`) as `(seconds, nanoseconds)` since the
/// Unix epoch: the boot's wall-clock base (`SYS_EXO_BOOT_WALLCLOCK_BASE_V1`)
/// plus the physical counter, as the Linux libOS and the vDSO count it. Fails
/// when the boot has no wall clock.
pub fn clock_realtime() -> Result<(u64, u32)> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let base = unsafe {
            crate::arch::kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_BOOT_WALLCLOCK_BASE_V1,
                0,
                0,
                0,
                0,
                0,
                0,
            )
        };
        if base <= 0 {
            return Err(Error::IOError);
        }
        let (ticks, frequency): (u64, u64);
        // SAFETY: the Kernel lets EL0 read the physical counter and its frequency.
        unsafe {
            core::arch::asm!("isb", "mrs {}, cntpct_el0", out(reg) ticks, options(nomem, nostack));
            core::arch::asm!("mrs {}, cntfrq_el0", out(reg) frequency, options(nomem, nostack));
        }
        let frequency = frequency.max(1);
        let nanos = (ticks % frequency).saturating_mul(1_000_000_000) / frequency;
        Ok((
            (base as u64).saturating_add(ticks / frequency),
            nanos as u32,
        ))
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    {
        Err(Error::IOError)
    }
}

#[inline(always)]
pub fn sys_write(fd: i32, buf: *const u8, count: usize) -> Result<usize> {
    let ret = unsafe {
        linux_abi_syscall3(
            crate::raw_linux_syscall::NR_WRITE,
            fd as usize,
            buf as usize,
            count,
        )
    };
    errno_translate(ret)
}

/// A test's answer to the native calls on a Linux host, which has no Kagiroi
/// Kernel: without one every native call answers ENOSYS there.
#[cfg(target_os = "linux")]
static NATIVE_CALL_FOR_TEST: spin::Mutex<Option<libos_common::ipc::channel::Native>> =
    spin::Mutex::new(None);

#[cfg(target_os = "linux")]
pub fn set_native_call_for_test(call: libos_common::ipc::channel::Native) {
    *NATIVE_CALL_FOR_TEST.lock() = Some(call);
}

/// A native call from a service or KEX, using the high-number entry.
fn native(nr: usize, a: [usize; 6]) -> isize {
    #[cfg(target_os = "linux")]
    {
        let call = *NATIVE_CALL_FOR_TEST.lock();
        if let Some(call) = call {
            return call(nr, a);
        }
    }
    // A native number: the Linux-number helper refuses it locally (ENOSYS).
    unsafe { kagiroi_exo_syscall6(nr, a[0], a[1], a[2], a[3], a[4], a[5]) }
}

/// The launcher maps both rings and the pool before publishing a KEX.
/// Test readability through the kernel without touching an absent page.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn wayland_channel_mapped() -> bool {
    wayland_channel_mapped_with(native)
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn wayland_channel_mapped_with(call: impl FnOnce(usize, [usize; 6]) -> isize) -> bool {
    let Ok(source) = usize::try_from(abi::spawn::WAYLAND_CHANNEL_CHILD_UVA_V1) else {
        return false;
    };
    let mut byte = 0u8;
    let destination = &mut byte as *mut u8 as usize;
    // OP_COPY returns zero on success. Even EAGAIN from a refused
    // source must keep the channel detached.
    call(
        abi::syscall::SYS_EXO_PROC_SELF_V1,
        [
            abi::proc_self::OP_COPY_V1 as usize,
            source,
            destination,
            1,
            0,
            0,
        ],
    ) == 0
}

#[cfg(all(test, target_pointer_width = "64"))]
#[test]
fn wayland_channel_requires_one_successful_byte_copy_from_the_fixed_page() {
    use abi::errno::{EAGAIN, EFAULT, ENOSYS, EPERM};
    for reply in [0, -EAGAIN, -EFAULT, -EPERM, -ENOSYS, 1] {
        let mut called = false;
        let mapped = wayland_channel_mapped_with(|nr, [op, src, dst, len, a, b]| {
            called = true;
            assert_eq!(nr, abi::syscall::SYS_EXO_PROC_SELF_V1);
            assert_eq!(op, abi::proc_self::OP_COPY_V1 as usize);
            assert_eq!(src as u64, abi::spawn::WAYLAND_CHANNEL_CHILD_UVA_V1);
            assert_ne!(dst, 0);
            assert_ne!(dst, src);
            assert_eq!((len, a, b), (1, 0, 0));
            reply
        });
        assert!(called);
        assert_eq!(mapped, reply == 0);
    }
}

/// Write to the KEX caller's own stdout route established by its launcher.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn write_spawn_stdout(bytes: &[u8]) -> Result<usize> {
    errno_translate(spawn_output(bytes, abi::proc_self::CONSOLE_ROUTE_V1))
}

/// An unbound KEX may have the console device as its stdout. The kernel
/// identifies this case explicitly and checks device access on the write.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn write_spawn_console(bytes: &[u8]) -> Result<usize> {
    write_spawn_console_with(|target| spawn_output(bytes, target))
}

#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn write_spawn_console_with(mut send: impl FnMut(u64) -> isize) -> Result<usize> {
    use abi::proc_self::{CONSOLE_DEVICE_V1, CONSOLE_ROUTE_V1};
    let written = send(CONSOLE_ROUTE_V1);
    if written == -abi::errno::ENXIO {
        return errno_translate(send(CONSOLE_DEVICE_V1));
    }
    errno_translate(written)
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
fn spawn_output(bytes: &[u8], target: u64) -> isize {
    use abi::proc_self as wire;

    let take = bytes.len().min(wire::CONSOLE_ROUTE_MAX_V1);
    unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_PROC_SELF_V1,
            wire::OP_CONSOLE_V1 as usize,
            bytes.as_ptr() as usize,
            take,
            target as usize,
            1,
            0,
        )
    }
}

#[inline(always)]
pub fn sys_read(fd: i32, buf: *mut u8, count: usize) -> Result<usize> {
    let ret = unsafe {
        linux_abi_syscall3(
            crate::raw_linux_syscall::NR_READ,
            fd as usize,
            buf as usize,
            count,
        )
    };
    errno_translate(ret)
}

#[inline(always)]
pub fn sys_close(fd: i32) -> Result<()> {
    let ret = unsafe { linux_abi_syscall1(crate::raw_linux_syscall::NR_CLOSE, fd as usize) };
    errno_translate(ret).map(|_| ())
}

#[inline(always)]
pub fn sys_getpid() -> Result<u32> {
    let ret = unsafe { linux_abi_syscall0(crate::raw_linux_syscall::NR_GETPID) };
    if ret >= 0 {
        Ok(ret as u32)
    } else {
        errno_translate(ret).map(|v| v as u32)
    }
}

#[cfg(all(test, not(any(target_os = "none", target_os = "unknown"))))]
mod host_syscall_boundary_tests {
    use super::*;

    #[test]
    fn only_an_unbound_output_can_select_the_console_device() {
        use abi::errno::{EACCES, EAGAIN, EFAULT, ENOSYS, ENXIO};
        use abi::proc_self::{CONSOLE_DEVICE_V1, CONSOLE_ROUTE_V1};
        for first in [3, -EACCES, -EAGAIN, -EFAULT, -ENOSYS, -ENXIO] {
            let mut calls = 0;
            let result = write_spawn_console_with(|target| {
                calls += 1;
                if calls == 1 {
                    assert_eq!(target, CONSOLE_ROUTE_V1);
                    first
                } else {
                    assert_eq!(target, CONSOLE_DEVICE_V1);
                    4
                }
            });
            if first == -ENXIO {
                assert_eq!((calls, result.ok()), (2, Some(4)));
            } else {
                assert_eq!(calls, 1);
                assert_eq!(result.ok(), usize::try_from(first).ok());
            }
        }
    }
}

#[inline(always)]
pub fn port_in(width: PortWidth, port: u16) -> Result<u32> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_PORT_IN,
            port as usize,
            width.bytes() as usize,
            0,
        )
    };
    if ret >= 0 {
        Ok(ret as u32)
    } else {
        errno_translate(ret).map(|v| v as u32)
    }
}

#[inline(always)]
pub fn port_out(width: PortWidth, port: u16, value: u32) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_PORT_OUT,
            port as usize,
            width.bytes() as usize,
            value as usize,
        )
    };
    if ret >= 0 {
        Ok(())
    } else {
        let _ = errno_translate(ret)?;
        Ok(())
    }
}

/// Set stdout route for current process: 0=Serial, 1=StdoutRing
#[inline(always)]
pub fn sys_route_set(route: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall1(libos_common::SYS_ROUTE_SET, route) };
    let _ = errno_translate(ret)?;
    Ok(())
}

/// Dump kernel dmesg snapshot to the current stdout route.
///
/// - route=0: serial
/// - route=1: currently bound stdout ring (if any)
#[inline(always)]
pub fn sys_debug_dmesg_dump(max_bytes: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall1(abi::syscall::SYS_DEBUG_DMESG_DUMP, max_bytes) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(not(test))]
pub fn sys_sched_set_next(core_id: usize, pid: u32) -> Result<()> {
    let ret =
        unsafe { kagiroi_exo_syscall3(abi::syscall::SYS_SCHED_SET_NEXT, core_id, pid as usize, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(test)]
pub fn sys_sched_set_next(_core_id: usize, _pid: u32) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
pub fn sys_exit(status: i32) -> ! {
    crate::proc_control::notify_exit(status);
    unsafe {
        let _ = linux_abi_syscall1(crate::raw_linux_syscall::NR_EXIT, status as usize);
    }
    // 万が一システムコールが戻ってきても、ここで無限ループ
    crate::arch::halt_forever()
}

#[inline(always)]
pub fn sys_exo_set_pgfault(handler: usize) {
    unsafe {
        let _ = kagiroi_exo_syscall1(SYS_EXO_SET_PGFAULT, handler);
    }
}

#[inline(always)]
pub fn sys_exo_set_pgfault_v1(cfg: &abi::pgfault::ExoPgfaultConfigV1) -> Result<bool> {
    libos_common::exo_set_pgfault_v1(cfg)
}

#[inline(always)]
pub fn sys_exo_pgfault_return() -> Result<()> {
    libos_common::exo_pgfault_return()
}

#[inline(always)]
pub fn sys_exo_bind_irq(
    cap: *const u8,
    ring_ptr: *mut libos_common::event::EventRing,
    ring_len: usize,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(SYS_EXO_BIND_IRQ, cap as usize, ring_ptr as usize, ring_len)
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_bind_irq2(cap: *const u8, ring_len: usize, out_uva: *mut u64) -> Result<()> {
    crate::arch::sys_exo_bind_irq2(cap, ring_len, out_uva)
}

// ---- LogSink (structured logging sink) helpers ----

#[inline(always)]
pub fn sys_log_register_sink(ring_uva: usize, total_len: usize) -> Result<usize> {
    let ret = unsafe {
        kagiroi_exo_syscall3(libos_common::SYS_LOG_REGISTER_SINK, ring_uva, total_len, 0)
    };
    errno_translate(ret)
}

#[inline(always)]
pub fn sys_log_register_sink_strict(
    ring_uva: usize,
    total_len: usize,
) -> Result<abi::log::LogSinkCapabilityV1> {
    let mut capability = abi::log::LogSinkCapabilityV1::strict_request();
    let ret = unsafe {
        kagiroi_exo_syscall4(
            libos_common::SYS_LOG_REGISTER_SINK,
            ring_uva,
            total_len,
            (&mut capability as *mut abi::log::LogSinkCapabilityV1) as usize,
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    };
    let sink_id = errno_translate(ret)?;
    if !capability.is_structurally_valid_strict() || capability.sink_id as usize != sink_id {
        return Err(Error::InvalidArgument);
    }
    Ok(capability)
}

#[inline(always)]
pub fn sys_log_bind(sink_id: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall3(libos_common::SYS_LOG_BIND, sink_id, 0, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_log_bind_strict(capability: &abi::log::LogSinkCapabilityV1) -> Result<()> {
    if !capability.is_structurally_valid_strict() {
        return Err(Error::InvalidArgument);
    }
    let ret = unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_LOG_BIND,
            capability.sink_id as usize,
            (capability as *const abi::log::LogSinkCapabilityV1) as usize,
            core::mem::size_of::<abi::log::LogSinkCapabilityV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_log_bind_serial() -> Result<()> {
    sys_log_bind(0)
}

// ---- MemObj (surfv2 draft) ----
#[inline(always)]
pub fn sys_memobj_create(size: usize, flags: usize) -> Result<usize> {
    let ret = unsafe { kagiroi_exo_syscall3(abi::surfv2::SYS_MEMOBJ_CREATE, size, flags, 0) };
    errno_translate(ret)
}
#[inline(always)]
pub fn sys_memobj_import(cap_uva: usize, count: usize) -> Result<usize> {
    let ret = unsafe { kagiroi_exo_syscall3(abi::surfv2::SYS_MEMOBJ_IMPORT, cap_uva, count, 0) };
    errno_translate(ret)
}
#[inline(always)]
pub fn sys_memobj_map(memobj: usize, uva: usize, perm: libos_common::cap::Perm) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::surfv2::SYS_MEMOBJ_MAP,
            memobj,
            uva,
            perm.bits() as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}
#[inline(always)]
pub fn sys_memobj_unmap(memobj: usize, uva: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall3(abi::surfv2::SYS_MEMOBJ_UNMAP, memobj, uva, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}
#[inline(always)]
pub fn sys_memobj_release(memobj: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall1(abi::surfv2::SYS_MEMOBJ_RELEASE, memobj) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn storage_namespace_grant(namespace_id: u32, device_mask: u32) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_STORAGE_NAMESPACE_GRANT,
            namespace_id as usize,
            device_mask as usize,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn storage_ipc_shm_init(boot_info: *const BootInfo) -> Result<()> {
    storage_shm_queue::init_from_bootinfo(boot_info)
}

#[inline(always)]
pub fn storage_ipc_shm_pages_from_bootinfo(
    boot_info: *const BootInfo,
) -> Result<[Capability; storage_shm_queue::STORAGE_IPC_QUEUE_PAGE_COUNT]> {
    storage_shm_queue::select_queue_pages_from_bootinfo(boot_info)
}

#[inline(always)]
pub fn storage_ipc_shm_init_default() -> Result<()> {
    storage_ipc_shm_init(bootinfo_base() as *const BootInfo)
}

#[inline(always)]
pub fn xchan_flow_telemetry_snapshot() -> libos_common::flow_telemetry::XchanFlowTelemetryV1 {
    storage_shm_queue::xchan_flow_telemetry_snapshot()
}

#[inline(always)]
pub fn storage_ipc_submit(req: *const u8, len: usize) -> Result<u64> {
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        storage_client::log_fs_line(b"storage ipc submit enter");
        storage_client::log_fs_direct_line(b"[FSDBG] storage ipc submit pre_syscall");
    }
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        emit_ipc_submit_log("ipc_submit_enter", req, len, |log| {
            log.dec(
                "return_count_before",
                STORAGE_IPC_SUBMIT_RETURN_COUNT.load(AtomicOrdering::Relaxed),
            );
        });
    }
    let rsp_before = if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        let rsp = crate::arch::read_stack_pointer();
        Some(rsp)
    } else {
        None
    };
    let submit_result = storage_shm_queue::submit_wire(req, len);
    let counter_after = STORAGE_IPC_SUBMIT_RETURN_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        storage_client::log_fs_direct_line(b"[FSDBG] storage ipc submit post_raw");
        let counter_msg = alloc::format!(
            "[FSDBG] storage ipc submit post_syscall count={}",
            counter_after
        );
        storage_client::log_fs_direct_line(counter_msg.as_bytes());
    }
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        emit_ipc_submit_log("ipc_submit_post_raw", req, len, |log| {
            log.dec("return_count_after", counter_after);
            match &submit_result {
                Ok(seq) => log.seq(*seq),
                Err(err) => {
                    let text = format!("{:?}", err);
                    log.note("error", text.as_str());
                }
            }
        });
    }
    let rsp_after = if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        let rsp = crate::arch::read_stack_pointer();
        Some(rsp)
    } else {
        None
    };
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        let raw_msg = alloc::format!(
            "[FSDBG] storage ipc submit result={:?} len=0x{:x} rsp_pre=0x{:x} rsp_post=0x{:x}",
            submit_result,
            len,
            rsp_before.unwrap_or(0),
            rsp_after.unwrap_or(0)
        );
        storage_client::log_fs_direct_line(raw_msg.as_bytes());

        let direct_debug = b"[FSDBG] storage ipc submit returned\n";
        if let Err(err) = storage_client::log_direct(direct_debug) {
            let mut buf = [0u8; 160];
            let mut idx = 0;
            storage_client::push_bytes(&mut buf, &mut idx, b"storage ipc submit log_direct err=");
            storage_client::push_error(&mut buf, &mut idx, &err);
            storage_client::log_fs_line(&buf[..idx]);
        }
        storage_client::log_fs_direct_line(b"[FSDBG] storage ipc submit after raw syscall");
    }
    if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
        storage_client::log_fs_direct_line(b"[FSDBG] storage ipc submit after errno_translate");
    }
    match submit_result {
        Ok(seq) => {
            if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
                emit_ipc_submit_log("ipc_submit_result_ok", req, len, |log| {
                    log.seq(seq);
                    log.dec("return_count", counter_after);
                });
            }
            if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
                let msg = alloc::format!(
                    "[FSDBG] storage ipc submit errno_translate ok seq=0x{:x}",
                    seq
                );
                storage_client::log_fs_direct_line(msg.as_bytes());
                storage_client::log_fs_line(b"storage ipc submit exit");
            }
            Ok(seq)
        }
        Err(err) => {
            let err_msg = alloc::format!("{:?}", err);
            if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
                emit_ipc_submit_log("ipc_submit_result_err", req, len, |log| {
                    log.dec("return_count", counter_after);
                    log.note("error", err_msg.as_str());
                });
            }
            if storage_client::STORAGE_IPC_SUBMIT_VERBOSE {
                let msg =
                    alloc::format!("[FSDBG] storage ipc submit errno_translate err={:?}", err);
                storage_client::log_fs_direct_line(msg.as_bytes());
                storage_client::log_fs_line(b"storage ipc submit exit");
            }
            Err(err)
        }
    }
}

#[inline(always)]
pub fn storage_ipc_submit_quiet(req: *const u8, len: usize) -> Result<u64> {
    let msg = format!(
        "[IDENTDBG] storage_ipc_submit_quiet enter ptr=0x{:016x} len=0x{:x}",
        req as usize, len
    );
    let _ = storage_client::log_direct(msg.as_bytes());
    let submit_result = storage_shm_queue::submit_wire(req, len);
    STORAGE_IPC_SUBMIT_QUIET_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let msg = format!(
        "[IDENTDBG] storage_ipc_submit_quiet post_submit result={:?}",
        submit_result
    );
    storage_client::log_serial_unchecked(&[msg.as_bytes()]);
    let msg = format!(
        "[IDENTDBG] storage_ipc_submit_quiet result={:?}",
        submit_result
    );
    let _ = storage_client::log_direct(msg.as_bytes());
    submit_result
}

#[inline(always)]
pub fn storage_dma_attach(
    device_id: u16,
    dma_cap: &libos_common::cap::Capability,
    region_kind: u32,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_STORAGE_DMA_ATTACH,
            device_id as usize,
            dma_cap as *const _ as usize,
            region_kind as usize,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn storage_queue_dma_info(info: &mut abi::storage::StorageQueueDmaInfo) -> Result<()> {
    let boot_info = bootinfo_base() as *const BootInfo;
    let base_pfn = storage_shm_queue::queue_base_pfn()
        .filter(|pfn| *pfn != 0)
        .or_else(|| storage_shm_queue::query_base_pfn_from_bootinfo(boot_info).ok())
        .ok_or(Error::NotFound)?;
    info.base_pfn = base_pfn;
    info.page_count = storage_shm_queue::STORAGE_IPC_QUEUE_PAGE_COUNT as u32;
    info.kernel_vaddr = 0;
    info.flags = 0;
    Ok(())
}

#[inline(always)]
pub fn storage_queue_debug_slot(
    slot_index: u16,
    out: &mut abi::storage::StorageQueueDebugSlot,
) -> Result<()> {
    storage_shm_queue::debug_slot(slot_index, out)
}

fn log_completion_push_storagelog(
    event: &str,
    entry: &abi::storage::StorageCompletion,
    err: Option<&libos_common::Error>,
) {
    if !storage_client::STORAGE_TRACE_ENABLED && err.is_none() {
        let _ = (event, entry);
        return;
    }
    let mut err_buf = None;
    let msg = crate::storage_log::format_storage_log(
        crate::storage_log::COMPONENT_STORAGEOS,
        event,
        |log| {
            log.phase("completion_push");
            log.seq(entry.seq_no);
            log.status(entry.status as u32);
            log.token(entry.user_token);
            if let Some(err) = err {
                let text = err_buf.get_or_insert_with(|| format!("{:?}", err));
                log.note("error", text.as_str());
            }
        },
    );
    serial_println!("{}", msg);
}

fn log_completion_push_syscall_timing(
    event: &str,
    entry: &abi::storage::StorageCompletion,
    tsc_start: u64,
    tsc_end: Option<u64>,
    err: Option<&libos_common::Error>,
) {
    if !storage_client::STORAGE_TRACE_ENABLED && err.is_none() {
        let _ = (event, entry, tsc_start, tsc_end);
        return;
    }
    let mut err_buf = None;
    let msg = crate::storage_log::format_storage_log(
        crate::storage_log::COMPONENT_STORAGEOS,
        event,
        |log| {
            log.phase("completion_push");
            log.seq(entry.seq_no);
            log.status(entry.status as u32);
            log.token(entry.user_token);
            log.hex("tsc_enter", tsc_start);
            if let Some(end) = tsc_end {
                log.hex("tsc_exit", end);
                log.hex("tsc_delta", end.wrapping_sub(tsc_start));
            }
            if let Some(err) = err {
                let text = err_buf.get_or_insert_with(|| format!("{:?}", err));
                log.note("error", text.as_str());
            }
        },
    );
    serial_println!("{}", msg);
}

#[inline(always)]
pub fn rdtsc_now() -> u64 {
    crate::arch::rdtsc()
}

fn emit_ipc_submit_log(
    event: &str,
    req_ptr: *const u8,
    len: usize,
    build: impl FnOnce(&mut crate::storage_log::StorageLogBuilder),
) {
    let msg = crate::storage_log::format_storage_log(
        crate::storage_log::COMPONENT_DISPLAYOS,
        event,
        |log| {
            log.hex("req_ptr", req_ptr as u64);
            log.dec("len", len as u64);
            build(log);
        },
    );
    serial_println!("{}", msg);
}

#[track_caller]
#[inline(always)]
pub fn storage_completion_push(entry: &abi::storage::StorageCompletion) -> Result<()> {
    log_completion_push_call(entry, Location::caller());
    log_completion_push_storagelog("completion_push_enter", entry, None);
    let tsc_enter = rdtsc_now();
    log_completion_push_syscall_timing("completion_push_sys_enter", entry, tsc_enter, None, None);
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_STORAGE_COMPLETION_PUSH,
            entry as *const abi::storage::StorageCompletion as usize,
            0,
            0,
        )
    };
    match errno_translate(ret) {
        Ok(_) => {
            let tsc_exit = rdtsc_now();
            log_completion_push_syscall_timing(
                "completion_push_sys_ret",
                entry,
                tsc_enter,
                Some(tsc_exit),
                None,
            );
            log_completion_push_outcome(entry, None);
            log_completion_push_storagelog("completion_push_ok", entry, None);
            Ok(())
        }
        Err(err) => {
            let tsc_exit = rdtsc_now();
            log_completion_push_syscall_timing(
                "completion_push_sys_ret",
                entry,
                tsc_enter,
                Some(tsc_exit),
                Some(&err),
            );
            log_completion_push_outcome(entry, Some(&err));
            log_completion_push_storagelog("completion_push_err", entry, Some(&err));
            Err(err)
        }
    }
}

static COMPLETION_PUSH_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static COMPLETION_PUSH_RESULT_COUNT: AtomicUsize = AtomicUsize::new(0);

fn log_completion_push_call(
    entry: &abi::storage::StorageCompletion,
    location: &'static Location<'static>,
) {
    if COMPLETION_PUSH_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) >= 64 {
        return;
    }
    let msg = format!(
        "storage completion push caller={}#{}:{} seq=0x{:x} status=0x{:x} token=0x{:x} entry_ptr=0x{:x}",
        location.file(),
        location.line(),
        location.column(),
        entry.seq_no,
        entry.status,
        entry.user_token,
        entry as *const _ as usize,
    );
    storage_client::log_fs_line(msg.as_bytes());
}

fn log_completion_push_outcome(
    entry: &abi::storage::StorageCompletion,
    err: Option<&libos_common::Error>,
) {
    if COMPLETION_PUSH_RESULT_COUNT.fetch_add(1, AtomicOrdering::Relaxed)
        >= COMPLETION_PUSH_RESULT_LIMIT
    {
        return;
    }
    let msg = match err {
        Some(err) => format!(
            "storage completion push result err seq=0x{:x} status=0x{:x} token=0x{:x} err={:?}",
            entry.seq_no, entry.status, entry.user_token, err
        ),
        None => format!(
            "storage completion push result ok seq=0x{:x} status=0x{:x} token=0x{:x}",
            entry.seq_no, entry.status, entry.user_token
        ),
    };
    storage_client::log_fs_line(msg.as_bytes());
}

#[inline(always)]
pub fn storage_completion_poll(entry: &mut abi::storage::StorageCompletion) -> Result<()> {
    storage_shm_queue::poll_completion(entry)
}

fn decode_claim_receipt_v1(
    receipt: ClaimReceiptV1,
    expected_res_id: u32,
    expected_rights: u32,
) -> Result<(Capability, ClaimDispositionV1)> {
    let disposition = receipt.validate().map_err(|_| Error::InvalidArgument)?;
    if receipt.capability.res_id != expected_res_id || receipt.capability.rights != expected_rights
    {
        return Err(Error::InvalidArgument);
    }
    Ok((receipt.capability, disposition))
}

/// Claim one exact resource and return the observable rollback disposition
/// from the same atomic Kernel copyout.
#[inline(always)]
pub fn exo_claim_with_disposition(
    res: libos_common::resid::ResId,
    rights: libos_common::cap::Rights,
) -> Result<(Capability, ClaimDispositionV1)> {
    let mut receipt = ClaimReceiptV1::default();
    let ret = unsafe {
        kagiroi_exo_syscall3(
            SYS_EXO_CLAIM,
            res.0 as usize,
            rights.bits() as usize,
            (&mut receipt as *mut ClaimReceiptV1) as usize,
        )
    };
    let _ = errno_translate(ret)?;
    decode_claim_receipt_v1(receipt, res.0, rights.bits())
}

#[cfg(test)]
mod claim_receipt_tests {
    use super::*;
    use abi::capability::{CLAIM_RECEIPT_VERSION_V1, ClaimReceiptValidationErrorV1};

    fn valid_receipt() -> ClaimReceiptV1 {
        ClaimReceiptV1::new(
            Capability {
                res_id: 0xA100_0041,
                rights: 0x21,
                mac: 0x1122_3344_5566_7788,
            },
            ClaimDispositionV1::NewlyAcquired,
        )
    }

    #[test]
    fn public_claim_receipt_decoder_rejects_every_non_exact_header() {
        let receipt = valid_receipt();
        assert!(matches!(
            decode_claim_receipt_v1(receipt, 0xA100_0041, 0x21),
            Ok((_, ClaimDispositionV1::NewlyAcquired))
        ));

        let mut invalid_version = receipt;
        invalid_version.version = CLAIM_RECEIPT_VERSION_V1 + 1;
        assert_eq!(
            invalid_version.validate(),
            Err(ClaimReceiptValidationErrorV1::UnsupportedVersion)
        );
        assert_eq!(
            decode_claim_receipt_v1(invalid_version, 0xA100_0041, 0x21),
            Err(Error::InvalidArgument)
        );

        let mut invalid_disposition = receipt;
        invalid_disposition.disposition = 0xFFFF;
        assert_eq!(
            invalid_disposition.validate(),
            Err(ClaimReceiptValidationErrorV1::InvalidDisposition)
        );
        assert_eq!(
            decode_claim_receipt_v1(invalid_disposition, 0xA100_0041, 0x21),
            Err(Error::InvalidArgument)
        );

        let mut invalid_reserved = receipt;
        invalid_reserved.reserved0 = 1;
        assert_eq!(
            invalid_reserved.validate(),
            Err(ClaimReceiptValidationErrorV1::ReservedNotZero)
        );
        assert_eq!(
            decode_claim_receipt_v1(invalid_reserved, 0xA100_0041, 0x21),
            Err(Error::InvalidArgument)
        );

        assert_eq!(
            decode_claim_receipt_v1(receipt, 0xA100_0042, 0x21),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            decode_claim_receipt_v1(receipt, 0xA100_0041, 0x20),
            Err(Error::InvalidArgument)
        );
    }
}

#[inline(always)]
pub fn sys_exo_pt_commit(
    tx_ptr: usize,
    tx_len: usize,
    out_ptr: usize,
    out_len: usize,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_PT_COMMIT,
            tx_ptr,
            tx_len,
            out_ptr,
            out_len,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_cache_maint(
    cap_ptr: *const Capability,
    offset: u64,
    len: u64,
    op: u32,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_CACHE_MAINT,
            cap_ptr as usize,
            offset as usize,
            len as usize,
            op as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_commit(
    tx_ptr: usize,
    tx_len: usize,
    cert_ptr: usize,
    cert_len: usize,
    out_ptr: usize,
    out_len: usize,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_COMMIT,
            tx_ptr,
            tx_len,
            cert_ptr,
            cert_len,
            out_ptr,
            out_len,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_grant(pid: u32, cap: *const Capability, domain: CapabilityDomain) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            SYS_EXO_GRANT,
            pid as usize,
            cap as usize,
            domain.as_raw() as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn exo_grant(pid: u32, cap: &Capability) -> Result<()> {
    sys_exo_grant(pid, cap as *const Capability, CapabilityDomain::GENERIC)
}

#[inline(always)]
pub fn exo_grant_for_domain(pid: u32, cap: &Capability, domain: CapabilityDomain) -> Result<()> {
    sys_exo_grant(pid, cap as *const Capability, domain)
}

#[inline(always)]
fn sys_exo_register_dma_missing_binding(
    out: *mut Capability,
    page_caps: &[Capability],
) -> Result<()> {
    if page_caps.is_empty() {
        return Err(Error::InvalidArgument);
    }
    let request = abi::iommu_control::DmaRegistrationRequestV2::new(
        Capability::default(),
        page_caps.as_ptr() as u64,
        page_caps.len() as u32,
    );
    let ret = unsafe {
        kagiroi_exo_syscall3(
            SYS_EXO_REGISTER_DMA_V2,
            &request as *const _ as usize,
            out as usize,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

/// Sealed missing-binding diagnostic. It does not prove page rejection or
/// hardware isolation; no binding/range can be supplied and no DMA cap returned.
#[inline(always)]
pub fn diagnostic_probe_missing_dma_binding_rejection() -> Result<()> {
    let mut out = Capability::default();
    let forged = [Capability::default()];
    match sys_exo_register_dma_missing_binding(&mut out as *mut Capability, &forged) {
        Err(Error::InvalidArgument) => Ok(()),
        Ok(()) => Err(Error::IOError),
        Err(error) => Err(error),
    }
}

#[inline(always)]
pub fn sys_exo_map_caps(
    cap_array_uva: usize,
    count: usize,
    dest_uva: usize,
    perm: Perm,
) -> Result<()> {
    if count == 0 {
        return Err(Error::InvalidArgument);
    }
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_MAP_CAPS,
            cap_array_uva,
            count,
            dest_uva,
            perm.bits() as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn map_caps_slice(caps: &[Capability], dest_uva: usize, perm: Perm) -> Result<()> {
    if caps.is_empty() {
        return Err(Error::InvalidArgument);
    }
    sys_exo_map_caps(caps.as_ptr() as usize, caps.len(), dest_uva, perm)
}

#[inline(always)]
pub fn sys_exo_page_map(
    root: *const Capability,
    cap: *const Capability,
    vaddr: usize,
    perm: u32,
) -> Result<()> {
    // 新ABI: (root, page, vaddr, perm)
    let ret = unsafe {
        kagiroi_exo_syscall4(
            SYS_EXO_PAGE_MAP,
            root as usize,
            cap as usize,
            vaddr,
            perm as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn exo_page_map(root: &Capability, cap: &Capability, vaddr: usize, perm: Perm) -> Result<()> {
    sys_exo_page_map(
        root as *const Capability,
        cap as *const Capability,
        vaddr,
        perm.bits(),
    )
}

#[inline(always)]
pub fn exo_page_map_rootless(cap: &Capability, vaddr: usize, perm: Perm) -> Result<()> {
    // root_cap_ptr = 0 to indicate mapping into current CR3 (kernel side handles fallback)
    let ret = unsafe {
        kagiroi_exo_syscall4(
            SYS_EXO_PAGE_MAP,
            0,
            cap as *const _ as usize,
            vaddr,
            perm.bits() as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_revoke(
    cap: *const Capability,
    lease_id: u32,
    deadline_ticks: u64,
    flags: u32,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall4(
            SYS_EXO_REVOKE,
            cap as usize,
            lease_id as usize,
            deadline_ticks as usize,
            flags as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn exo_revoke(cap: &Capability) -> Result<()> {
    sys_exo_revoke(cap as *const Capability, 0, 0, 0)
}

#[inline(always)]
pub fn exo_revoke_lease(cap: &Capability, lease_id: u32, deadline_ticks: u64) -> Result<()> {
    sys_exo_revoke(cap as *const Capability, lease_id, deadline_ticks, 0)
}

#[inline(always)]
pub fn sys_exo_abort() -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall0(SYS_EXO_ABORT) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn exo_abort() -> Result<()> {
    sys_exo_abort()
}

#[inline(always)]
pub fn exo_reclaim_poll() -> Result<Option<abi::reclaim::ExoReclaimRequestV1>> {
    libos_common::exo_reclaim_poll()
}

#[inline(always)]
pub fn exo_reclaim_release(
    session_id: u32,
    entries: &[abi::reclaim::ExoReclaimReleaseV1],
) -> Result<usize> {
    libos_common::exo_reclaim_release(session_id, entries)
}

#[inline(always)]
pub fn exo_reclaim_status(session_id: u32, status_flags: u32, released_pages: u32) -> Result<()> {
    libos_common::exo_reclaim_status(session_id, status_flags, released_pages)
}

#[inline(always)]
fn exo_set_resume_impl(
    entry: usize,
    stack: usize,
    context: ResumeContext,
    loc: &'static Location<'static>,
) -> Result<()> {
    let count = EXO_SET_RESUME_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
    let version = EXO_SET_RESUME_VERSION
        .fetch_add(1, AtomicOrdering::SeqCst)
        .wrapping_add(1);
    if count < EXO_SET_RESUME_LOG_LIMIT {
        let msg = alloc::format!(
            "[FSDBG] exo_set_resume entry=0x{:x} stack=0x{:x} ver={} caller={}:{} ctx={}",
            entry,
            stack,
            version,
            loc.file(),
            loc.line(),
            context.label()
        );
        crate::storage_client::log_fs_direct_line(msg.as_bytes());
        let wait_stack = crate::storage_client::last_wait_resume_stack();
        if wait_stack != 0
            && wait_stack == stack
            && !loc.file().contains("storage/client.rs")
            && !loc.file().contains("storage_client.rs")
        {
            let seq = crate::storage_client::last_wait_resume_seq();
            let warn = alloc::format!(
                "[FSDBG] exo_set_resume override seq=0x{:x} caller={}:{} ctx={}",
                seq,
                loc.file(),
                loc.line(),
                context.label()
            );
            crate::storage_client::log_fs_direct_line(warn.as_bytes());
        }
    }
    crate::storage_client::note_exo_set_resume_with_context(
        entry,
        stack,
        version,
        loc.file(),
        loc.line(),
        context,
    );
    let ret = unsafe { kagiroi_exo_syscall3(libos_common::SYS_EXO_SET_RESUME, entry, stack, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[track_caller]
pub fn exo_set_resume_with_context(
    entry: usize,
    stack: usize,
    context: ResumeContext,
) -> Result<()> {
    let loc = Location::caller();
    exo_set_resume_impl(entry, stack, context, loc)
}

#[inline(always)]
#[track_caller]
pub fn exo_set_resume(entry: usize, stack: usize) -> Result<()> {
    let loc = Location::caller();
    let context = ResumeContext::inferred_from_file(loc.file());
    exo_set_resume_impl(entry, stack, context, loc)
}

#[inline(always)]
pub fn storage_wait_resume_share(slot: *const StorageWaitResumeSlot) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_STORAGE_WAIT_RESUME_SHARE,
            slot as usize,
            core::mem::size_of::<StorageWaitResumeSlot>(),
            0,
        )
    };
    errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn storage_get_pid() -> Result<u32> {
    let ret = unsafe { kagiroi_exo_syscall1(abi::syscall::SYS_STORAGE_GET_PID, 0) };
    errno_translate(ret).map(|pid| pid as u32)
}

#[inline(always)]
pub fn storage_pid_cached() -> u32 {
    storage_client::storage_pid_cached()
}

pub fn refresh_storage_pid_cache() -> Result<u32> {
    match storage_get_pid() {
        Ok(pid) => {
            storage_client::update_storage_pid_cache(pid);
            Ok(pid)
        }
        Err(err) => Err(err),
    }
}

pub fn ensure_storage_pid_cached(label: &'static str) -> u32 {
    let pid = storage_pid_cached();
    if pid == 0 {
        let _ = refresh_storage_pid_cache();
        let refreshed = storage_pid_cached();
        let msg = format!(
            "[FSDBG] storage_pid ensure label={} pid={}",
            label, refreshed
        );
        storage_client::log_fs_direct_line(msg.as_bytes());
        refreshed
    } else {
        pid
    }
}

// ---- Kagiroi-native IPC helpers (pipe/epoll/local socket) ----

use libos_common::ipc::{
    epoll::{EPOLLIN, EPOLLOUT, Epoll, EpollItem},
    eventfd::EventFd,
    fd_table::{FdDescriptorFlags, FdKind, FdMetadata, FdOps, FdStatusFlags, FdTable},
    pipe::Pipe,
    socket::LocalSocket,
    timerfd::{TimerFd, TimerSpec},
};
use libos_common::task::WaitSet;
use spin::Mutex as SpinMutex;

static IPC_FD_TABLE: SpinMutex<Option<FdTable>> = SpinMutex::new(None);
const CLOCK_MONOTONIC: i32 = 1;
const LINUX_FD_CLOEXEC: u32 = 1;
const LINUX_O_ACCMODE: u32 = 0x0000_0003;
const LINUX_O_NONBLOCK: u32 = 0x0000_0800;
const LINUX_F_DUPFD: i32 = 0;
const LINUX_F_GETFD: i32 = 1;
const LINUX_F_SETFD: i32 = 2;
const LINUX_F_GETFL: i32 = 3;
const LINUX_F_SETFL: i32 = 4;
const LINUX_F_DUPFD_CLOEXEC: i32 = 1030;

fn ipc_table() -> &'static SpinMutex<Option<FdTable>> {
    &IPC_FD_TABLE
}

fn ipc_table_mut() -> core::result::Result<spin::mutex::MutexGuard<'static, Option<FdTable>>, Error>
{
    Ok(ipc_table().lock())
}

fn with_ipc_fd_ops<T>(fd: i32, f: impl FnOnce(&mut dyn FdOps) -> Result<T>) -> Result<T> {
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let entry = table.get_mut(fd)?;
    f(entry.ops.as_mut())
}

fn register_native_fd(inner_fd: i32) -> Result<i32> {
    crate::fd_registry::register_native_ipc(inner_fd)
}

pub fn ipc_init() {
    let mut guard = ipc_table().lock();
    if guard.is_none() {
        *guard = Some(FdTable::new());
    }
}

pub fn pipe_create() -> Result<(i32, i32)> {
    let (r, w) = Pipe::pair();
    let r_kind = r.fd_kind();
    let w_kind = w.fd_kind();
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let rfd =
        register_native_fd(table.insert_with_meta(r.into_fd_ops(), FdMetadata::new(r_kind))?)?;
    let wfd =
        register_native_fd(table.insert_with_meta(w.into_fd_ops(), FdMetadata::new(w_kind))?)?;
    Ok((rfd, wfd))
}

pub fn socketpair_create() -> Result<(i32, i32)> {
    socketpair_create_with_flags(false, false)
}

pub fn socketpair_create_with_flags(nonblock: bool, cloexec: bool) -> Result<(i32, i32)> {
    let (a, b) = LocalSocket::pair();
    let a_kind = a.fd_kind();
    let b_kind = b.fd_kind();
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let descriptor_flags = if cloexec {
        FdDescriptorFlags::CLOEXEC
    } else {
        FdDescriptorFlags::EMPTY
    };
    let status_flags = if nonblock {
        FdStatusFlags::NONBLOCK
    } else {
        FdStatusFlags::EMPTY
    };
    let afd = table.insert_with_meta(
        a.into_fd_ops(),
        FdMetadata::with_flags(a_kind, descriptor_flags, status_flags),
    )?;
    let bfd = table.insert_with_meta(
        b.into_fd_ops(),
        FdMetadata::with_flags(b_kind, descriptor_flags, status_flags),
    )?;
    Ok((register_native_fd(afd)?, register_native_fd(bfd)?))
}

pub fn eventfd_create_with_flags(
    initval: u64,
    nonblock: bool,
    cloexec: bool,
    semaphore: bool,
) -> Result<i32> {
    let eventfd = EventFd::new(initval, nonblock, semaphore);
    let kind = eventfd.fd_kind();
    let descriptor_flags = if cloexec {
        FdDescriptorFlags::CLOEXEC
    } else {
        FdDescriptorFlags::EMPTY
    };
    let status_flags = if nonblock {
        FdStatusFlags::NONBLOCK
    } else {
        FdStatusFlags::EMPTY
    };
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let fd = table.insert_with_meta(
        eventfd.into_fd_ops(),
        FdMetadata::with_flags(kind, descriptor_flags, status_flags),
    )?;
    register_native_fd(fd)
}

#[inline]
fn current_monotonic_ms() -> u64 {
    libos_common::query_telemetry()
        .map(|telemetry| telemetry.scheduler_ticks)
        .unwrap_or(0)
}

pub fn timerfd_create_with_flags(clock_id: i32, nonblock: bool, cloexec: bool) -> Result<i32> {
    if clock_id != CLOCK_MONOTONIC {
        return Err(Error::InvalidArgument);
    }
    let timerfd = TimerFd::new(nonblock);
    let kind = timerfd.fd_kind();
    let descriptor_flags = if cloexec {
        FdDescriptorFlags::CLOEXEC
    } else {
        FdDescriptorFlags::EMPTY
    };
    let status_flags = if nonblock {
        FdStatusFlags::NONBLOCK
    } else {
        FdStatusFlags::EMPTY
    };
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let fd = table.insert_with_meta(
        timerfd.into_fd_ops(),
        FdMetadata::with_flags(kind, descriptor_flags, status_flags),
    )?;
    register_native_fd(fd)
}

pub fn timerfd_settime(
    fd: i32,
    flags: u32,
    new_value: TimerSpec,
    old_value: Option<&mut TimerSpec>,
) -> Result<()> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let old = with_ipc_fd_ops(inner_fd, |ops| {
        ops.timerfd_settime(flags, new_value, current_monotonic_ms())
    })?;
    if let Some(out) = old_value {
        *out = old;
    }
    Ok(())
}

pub fn timerfd_gettime(fd: i32) -> Result<TimerSpec> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    with_ipc_fd_ops(inner_fd, |ops| ops.timerfd_gettime(current_monotonic_ms()))
}

pub fn fd_metadata(fd: i32) -> Result<FdMetadata> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    table.get_meta(inner_fd).copied()
}

pub fn fd_fcntl_getfd(fd: i32) -> Result<usize> {
    if let Ok(raw_fd) = crate::fd_registry::raw_host_fd(fd) {
        return crate::raw_linux_syscall::raw_host_fcntl(raw_fd, LINUX_F_GETFD, 0);
    }
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let meta = table.get_meta(inner_fd)?;
    let flags = if meta.descriptor_flags.contains(FdDescriptorFlags::CLOEXEC) {
        LINUX_FD_CLOEXEC
    } else {
        0
    };
    Ok(flags as usize)
}

pub fn fd_fcntl_setfd(fd: i32, flags: u32) -> Result<usize> {
    if (flags & !LINUX_FD_CLOEXEC) != 0 {
        return Err(Error::InvalidArgument);
    }
    if let Ok(raw_fd) = crate::fd_registry::raw_host_fd(fd) {
        return crate::raw_linux_syscall::raw_host_fcntl(raw_fd, LINUX_F_SETFD, flags as usize);
    }
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let descriptor_flags = if (flags & LINUX_FD_CLOEXEC) != 0 {
        FdDescriptorFlags::CLOEXEC
    } else {
        FdDescriptorFlags::EMPTY
    };
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    table.set_descriptor_flags(inner_fd, descriptor_flags)?;
    Ok(0)
}

pub fn fd_fcntl_getfl(fd: i32) -> Result<usize> {
    if let Ok(raw_fd) = crate::fd_registry::raw_host_fd(fd) {
        return crate::raw_linux_syscall::raw_host_fcntl(raw_fd, LINUX_F_GETFL, 0);
    }
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let meta = table.get_meta(inner_fd)?;
    let flags = if meta.status_flags.contains(FdStatusFlags::NONBLOCK) {
        LINUX_O_NONBLOCK
    } else {
        0
    };
    Ok(flags as usize)
}

pub fn fd_fcntl_setfl(fd: i32, flags: u32) -> Result<usize> {
    if let Ok(raw_fd) = crate::fd_registry::raw_host_fd(fd) {
        let current = crate::raw_linux_syscall::raw_host_fcntl(raw_fd, LINUX_F_GETFL, 0)? as u32;
        let unsupported_mutation = (flags ^ current) & !(LINUX_O_NONBLOCK | LINUX_O_ACCMODE);
        if unsupported_mutation != 0 {
            return Err(Error::InvalidArgument);
        }
        let next = (current & !LINUX_O_NONBLOCK) | (flags & LINUX_O_NONBLOCK);
        return crate::raw_linux_syscall::raw_host_fcntl(raw_fd, LINUX_F_SETFL, next as usize);
    }
    if (flags & !(LINUX_O_NONBLOCK | LINUX_O_ACCMODE)) != 0 {
        return Err(Error::InvalidArgument);
    }
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let status_flags = if (flags & LINUX_O_NONBLOCK) != 0 {
        FdStatusFlags::NONBLOCK
    } else {
        FdStatusFlags::EMPTY
    };
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let generation = table.get_meta(inner_fd)?.generation;
    table.set_status_flags_for_generation(generation, status_flags)?;
    Ok(0)
}

pub fn fd_fcntl_dupfd(fd: i32, min_fd: i32, cloexec: bool) -> Result<usize> {
    if min_fd < 0 {
        return Err(Error::InvalidArgument);
    }
    if let Ok(raw_fd) = crate::fd_registry::raw_host_fd(fd) {
        let cmd = if cloexec {
            LINUX_F_DUPFD_CLOEXEC
        } else {
            LINUX_F_DUPFD
        };
        let duplicate_raw_fd =
            crate::raw_linux_syscall::raw_host_fcntl(raw_fd, cmd, min_fd as usize)? as i32;
        return match crate::fd_registry::register_raw_host_min(duplicate_raw_fd, min_fd) {
            Ok(external_fd) => Ok(external_fd as usize),
            Err(err) => {
                let _ = crate::raw_linux_syscall::raw_host_close(duplicate_raw_fd);
                Err(err)
            }
        };
    }
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let descriptor_flags = if cloexec {
        FdDescriptorFlags::CLOEXEC
    } else {
        FdDescriptorFlags::EMPTY
    };
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let duplicate_inner_fd = table.duplicate_open_file_description(inner_fd, descriptor_flags)?;
    match crate::fd_registry::register_native_ipc_min(duplicate_inner_fd, min_fd) {
        Ok(external_fd) => Ok(external_fd as usize),
        Err(err) => {
            let _ = table.remove_and_close(duplicate_inner_fd);
            Err(err)
        }
    }
}

fn fd_read_inner(fd: i32, buf: &mut [u8]) -> Result<usize> {
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let entry = table.get_mut(fd)?;
    entry.ops.read(buf)
}

pub(crate) fn fd_read_native_op(fd: i32, buf: &mut [u8]) -> crate::fd_registry::NativeFdOp<usize> {
    crate::fd_registry::native_fd_op(fd, |inner_fd| fd_read_inner(inner_fd, buf))
}

pub fn fd_read(fd: i32, buf: &mut [u8]) -> Result<usize> {
    fd_read_inner(crate::fd_registry::native_fd(fd)?, buf)
}

fn fd_write_inner(fd: i32, buf: &[u8]) -> Result<usize> {
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let entry = table.get_mut(fd)?;
    entry.ops.write(buf)
}

pub(crate) fn fd_write_native_op(fd: i32, buf: &[u8]) -> crate::fd_registry::NativeFdOp<usize> {
    crate::fd_registry::native_fd_op(fd, |inner_fd| fd_write_inner(inner_fd, buf))
}

pub fn fd_write(fd: i32, buf: &[u8]) -> Result<usize> {
    fd_write_inner(crate::fd_registry::native_fd(fd)?, buf)
}

pub fn fd_poll_readiness(fd: i32) -> Result<u32> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    with_ipc_fd_ops(inner_fd, |ops| ops.poll())
}

pub(crate) fn native_sendmsg_with_fds(fd: i32, bytes: &[u8], fds: &[i32]) -> Result<usize> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let target_meta = table.get_meta(inner_fd).copied()?;
    if target_meta.kind != FdKind::LocalSocket {
        return Err(Error::InvalidArgument);
    }

    let mut transfers = Vec::with_capacity(fds.len());
    for source_fd in fds.iter().copied() {
        let source_inner_fd = crate::fd_registry::native_fd(source_fd)?;
        transfers.push(table.duplicate_for_rights_transfer(source_inner_fd)?);
    }

    let entry = table.get_mut(inner_fd)?;
    let wrote = entry.ops.sendmsg_write_payload(bytes, !fds.is_empty())?;
    if wrote > 0 {
        entry.ops.enqueue_rights_for_sendmsg(transfers)?;
    }
    Ok(wrote)
}

pub(crate) fn native_recvmsg_with_fds(
    fd: i32,
    out: &mut [u8],
    max_fds: usize,
    descriptor_flags: FdDescriptorFlags,
) -> Result<(usize, Vec<i32>)> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    let target_meta = table.get_meta(inner_fd).copied()?;
    if target_meta.kind != FdKind::LocalSocket {
        return Err(Error::InvalidArgument);
    }

    let (read_len, transfers) = {
        let entry = table.get_mut(inner_fd)?;
        entry.ops.recvmsg_preflight_rights_capacity(max_fds)?;
        let read_len = entry.ops.read(out)?;
        let transfers = if read_len == 0 {
            Vec::new()
        } else {
            entry.ops.recvmsg_dequeue_rights(max_fds)?
        };
        (read_len, transfers)
    };

    let mut received = Vec::with_capacity(transfers.len());
    for transfer in transfers {
        let received_inner_fd = match table.insert_transferred_fd(transfer, descriptor_flags) {
            Ok(inner_fd) => inner_fd,
            Err(err) => {
                for external_fd in received.drain(..) {
                    if let Ok(crate::fd_registry::FdTarget::NativeIpc(inner_fd)) =
                        crate::fd_registry::unregister(external_fd)
                    {
                        let _ = table.remove_and_close(inner_fd);
                    }
                }
                return Err(err);
            }
        };
        match register_native_fd(received_inner_fd) {
            Ok(external_fd) => received.push(external_fd),
            Err(err) => {
                let _ = table.remove_and_close(received_inner_fd);
                for external_fd in received.drain(..) {
                    if let Ok(crate::fd_registry::FdTarget::NativeIpc(inner_fd)) =
                        crate::fd_registry::unregister(external_fd)
                    {
                        let _ = table.remove_and_close(inner_fd);
                    }
                }
                return Err(err);
            }
        }
    }
    Ok((read_len, received))
}

pub fn fd_close(fd: i32) -> Result<()> {
    let inner_fd = crate::fd_registry::native_fd(fd)?;
    let mut guard = ipc_table_mut()?;
    let table = guard.as_mut().ok_or(Error::IOError)?;
    table.remove_and_close(inner_fd)?;
    let _ = crate::fd_registry::unregister(fd)?;
    Ok(())
}

pub fn epoll_create() -> Epoll {
    Epoll::new()
}

pub fn epoll_add(ep: &mut Epoll, fd: i32, events: u32) -> Result<()> {
    ep.add(fd, events)
}

pub fn epoll_del(ep: &mut Epoll, fd: i32) -> Result<()> {
    ep.del(fd)
}

fn epoll_wait_with_impl(ep: &Epoll, mut wait_impl: impl FnMut(WaitSet)) -> Result<Vec<EpollItem>> {
    let ready = ep.poll(|fd| {
        let inner_fd = crate::fd_registry::native_fd(fd)?;
        with_ipc_fd_ops(inner_fd, |ops| ops.poll())
    })?;
    if !ready.is_empty() {
        return Ok(ready);
    }
    let hint = ep.wait_hint(|fd| {
        let inner_fd = crate::fd_registry::native_fd(fd)?;
        with_ipc_fd_ops(inner_fd, |ops| ops.wait_hint())
    })?;
    if hint != WaitSet::NONE {
        wait_impl(hint);
    }
    ep.poll(|fd| {
        let inner_fd = crate::fd_registry::native_fd(fd)?;
        with_ipc_fd_ops(inner_fd, |ops| ops.poll())
    })
}

pub fn epoll_wait(ep: &Epoll) -> Result<Vec<EpollItem>> {
    epoll_wait_with_impl(ep, crate::storage::wait::wait)
}

pub fn epoll_in_out() -> (u32, u32) {
    (EPOLLIN, EPOLLOUT)
}

pub fn test_reset_all() {
    crate::fd_registry::reset_for_test();
    let mut guard = ipc_table().lock();
    *guard = Some(FdTable::new());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rootfs_read_at_rejects_invalid_paths_before_syscall() {
        let mut out = [0u8; 1];
        assert!(matches!(
            linux_fs::rootfs_read_at("", 0, &mut out),
            Err(Error::InvalidArgument)
        ));
        assert!(matches!(
            linux_fs::rootfs_read_at("bad\0path", 0, &mut out),
            Err(Error::InvalidArgument)
        ));
        let long = "a".repeat(4097);
        assert!(matches!(
            linux_fs::rootfs_read_at(long.as_str(), 0, &mut out),
            Err(Error::InvalidArgument)
        ));
        assert_eq!(linux_fs::rootfs_read_at("/not-read", 0, &mut []), Ok(0));
    }

    #[test]
    fn bound_rootfs_read_does_not_return_the_input_digest() {
        let digest = [7; 32];
        let mut short = [1; 4];
        let got = linux_fs::read_with_digest(&mut short, &digest, |wire| {
            assert_eq!(wire, &digest);
            wire[..5].copy_from_slice(b"hello");
            Ok(5)
        });
        assert_eq!(got, Ok(4));
        assert_eq!(short, *b"hell");

        let mut full = [1; 64];
        assert_eq!(
            linux_fs::read_with_digest(&mut full, &digest, |wire| {
                assert_eq!(wire[..32], digest);
                wire[..2].copy_from_slice(b"ok");
                Ok(2)
            }),
            Ok(2)
        );
        assert_eq!(&full[..2], b"ok");
        assert!(full[2..].iter().all(|b| *b == 1));

        assert_eq!(
            linux_fs::read_with_digest(&mut full, &digest, |_| Err(Error::IOError)),
            Err(Error::IOError)
        );
        assert_eq!(&full[..2], b"ok");
        assert!(full[2..].iter().all(|b| *b == 1));
        assert_eq!(
            linux_fs::read_with_digest(&mut full, &digest, |_| Ok(65)),
            Err(Error::IOError)
        );
    }
}
