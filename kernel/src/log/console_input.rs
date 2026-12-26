//! Transfer console input after the caller's subject policy has admitted it.
use super::{ExplicitStdout, has_explicit_stdout_sink, try_push_for_pid};
use crate::memory::io_copy;
use abi::errno::{EACCES, EAGAIN, EFAULT, ENXIO};
use abi::proc_self as wire;

const NR: usize = abi::syscall::SYS_EXO_PROC_SELF_V1;

/// The owner of both sinks validates the bounded request before it can
/// read any source bytes. A restricted caller can use only its binding.
pub(crate) fn write(
    pid: u32,
    src: u64,
    len: u64,
    target: u64,
    restricted: bool,
) -> Result<isize, isize> {
    let len = usize::try_from(len).map_err(|_| -abi::errno::EINVAL)?;
    match target {
        wire::CONSOLE_ROUTE_V1 if len <= wire::CONSOLE_ROUTE_MAX_V1 => {
            write_route(pid, src, len, restricted)
        }
        wire::CONSOLE_DEVICE_V1 if len <= wire::CONSOLE_DEVICE_MAX_V1 => {
            if !wire::console_device_admits_v1(restricted, has_explicit_stdout_sink(pid)) {
                return Err(-EACCES);
            }
            write_device(src, len)
        }
        _ => Err(-abi::errno::EINVAL),
    }
}

fn write_route(pid: u32, src: u64, len: usize, require_explicit: bool) -> Result<isize, isize> {
    if len == 0 {
        return Ok(0);
    }
    let bound = require_explicit
        .then(|| ExplicitStdout::capture(pid).ok_or(-EACCES))
        .transpose()?;
    let explicit = require_explicit || has_explicit_stdout_sink(pid);
    let take = wire::console_route_take_v1(len, explicit);
    let mut bytes = [0; wire::CONSOLE_ROUTE_MAX_V1];
    io_copy::read_current(NR, src, &mut bytes[..take])?;
    let written = match bound {
        Some(sink) => sink.write(&bytes[..take]),
        // The push itself checks the exact owner and enabled route
        // under one generation guard.
        None => try_push_for_pid(pid, &bytes[..take]),
    };
    match (written, explicit) {
        (true, _) => Ok(take as isize),
        (false, true) => Err(-EAGAIN),
        (false, false) => Err(-ENXIO),
    }
}

fn write_device(src: u64, len: usize) -> Result<isize, isize> {
    let mut bytes = [0u8; 512];
    let mut done = 0;
    while done < len {
        let chunk = (len - done).min(bytes.len());
        let at = src.checked_add(done as u64).ok_or(-EFAULT)?;
        if let Err(errno) = io_copy::read_current(NR, at, &mut bytes[..chunk]) {
            return if done == 0 {
                Err(errno)
            } else {
                Ok(done as isize)
            };
        }
        bytes[..chunk]
            .iter()
            .copied()
            .for_each(crate::arch::aarch64::uart::uart_putc);
        done += chunk;
    }
    Ok(len as isize)
}
