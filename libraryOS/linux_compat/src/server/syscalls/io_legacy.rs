use crate::raw_linux_syscall::{NR_CLOSE, NR_FCNTL, NR_READ, NR_WRITE};
use crate::server::fd_io::LinuxFdIo;
use crate::{Error, Result};

const F_DUPFD: i32 = 0;
const F_GETFD: i32 = 1;
const F_SETFD: i32 = 2;
const F_GETFL: i32 = 3;
const F_SETFL: i32 = 4;
const F_DUPFD_CLOEXEC: i32 = 1030;

fn u64_to_i32(value: u64) -> Result<i32> {
    if value > i32::MAX as u64 {
        return Err(Error::InvalidArgument);
    }
    Ok(value as i32)
}

fn u64_to_u32(value: u64) -> Result<u32> {
    if value > u32::MAX as u64 {
        return Err(Error::InvalidArgument);
    }
    Ok(value as u32)
}

pub fn handle_io_legacy(nr: usize, args: [u64; 6]) -> Result<usize> {
    let fd_io = LinuxFdIo::default();
    match nr {
        NR_READ => {
            let fd = args[0] as i32;
            let buf_ptr = args[1];
            let count = args[2] as usize;
            if count == 0 {
                return Ok(0);
            }
            if buf_ptr == 0 {
                return Err(Error::InvalidArgument);
            }
            let buf = unsafe { core::slice::from_raw_parts_mut(buf_ptr as *mut u8, count) };
            fd_io.read(fd, buf)
        }
        NR_WRITE => {
            let fd = args[0] as i32;
            let buf_ptr = args[1];
            let count = args[2] as usize;
            if count == 0 {
                return Ok(0);
            }
            if buf_ptr == 0 {
                return Err(Error::InvalidArgument);
            }
            let buf = unsafe { core::slice::from_raw_parts(buf_ptr as *const u8, count) };
            fd_io.write(fd, buf)
        }
        NR_CLOSE => {
            fd_io.close(args[0] as i32)?;
            Ok(0)
        }
        NR_FCNTL => {
            let fd = args[0] as i32;
            let cmd = u64_to_i32(args[1])?;
            match cmd {
                F_GETFD => crate::fd_fcntl_getfd(fd),
                F_SETFD => crate::fd_fcntl_setfd(fd, u64_to_u32(args[2])?),
                F_GETFL => crate::fd_fcntl_getfl(fd),
                F_SETFL => crate::fd_fcntl_setfl(fd, u64_to_u32(args[2])?),
                F_DUPFD => crate::fd_fcntl_dupfd(fd, u64_to_i32(args[2])?, false),
                F_DUPFD_CLOEXEC => crate::fd_fcntl_dupfd(fd, u64_to_i32(args[2])?, true),
                _ => Err(Error::InvalidArgument),
            }
        }
        _ => Err(Error::NotFound),
    }
}
