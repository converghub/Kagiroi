//! Capture a fixed child command and its consuming wait in the same guest.
use core::ffi::CStr;
pub(super) const NR_CLOSE: usize = 57;
pub(super) const NR_PIPE2: usize = 59;
pub(super) const NR_READ: usize = 63;
pub(super) const NR_WRITE: usize = 64;
pub(super) const NR_DUP3: usize = 24;
pub(super) const NR_CLONE: usize = 220;
pub(super) const NR_EXECVE: usize = 221;
pub(super) const NR_WAIT4: usize = 260;

pub(super) unsafe fn syscall(nr: usize, a: usize, b: usize, c: usize, d: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!("svc 0", in("x8") nr, inlateout("x0") a => ret,
            in("x1") b, in("x2") c, in("x3") d, in("x4") 0usize, in("x5") 0usize,
            clobber_abi("C"), options(nostack));
    }
    ret
}

pub(super) fn close(fd: usize) -> isize {
    unsafe { syscall(NR_CLOSE, fd, 0, 0, 0) }
}

fn child_error(pipe: i32, stage: u8, errno: isize) -> ! {
    let mut msg = *b"ERR_\0\0\0\0";
    msg[3] = stage;
    msg[4..].copy_from_slice(&(errno as i32).to_le_bytes());
    unsafe {
        syscall(NR_WRITE, pipe as usize, msg.as_ptr() as usize, msg.len(), 0);
    }
    linux_compat::sys_exit(120 + stage as i32);
}

fn exec_child(
    read_fd: i32,
    write_fd: i32,
    path: &CStr,
    argv: &[*const core::ffi::c_char],
    env: &[*const core::ffi::c_char],
) -> ! {
    let ret = close(read_fd as usize);
    if ret < 0 {
        child_error(write_fd, 1, ret);
    }
    if write_fd != 1 {
        let ret = unsafe { syscall(NR_DUP3, write_fd as usize, 1, 0, 0) };
        if ret != 1 {
            child_error(write_fd, 2, ret);
        }
        let ret = close(write_fd as usize);
        if ret < 0 {
            child_error(1, 3, ret);
        }
    }
    let ret = unsafe {
        syscall(
            NR_EXECVE,
            path.as_ptr() as usize,
            argv.as_ptr() as usize,
            env.as_ptr() as usize,
            0,
        )
    };
    child_error(1, 4, ret)
}

pub(super) fn observe(
    path: &CStr,
    argv: &[*const core::ffi::c_char],
    env: &[*const core::ffi::c_char],
    steps: &mut [i32; 7],
    bytes: &mut [u8],
) {
    let mut pipe = [-1i32; 2];
    steps[0] = unsafe { syscall(NR_PIPE2, pipe.as_mut_ptr() as usize, 0, 0, 0) } as i32;
    if steps[0] != 0 {
        return;
    }
    let child = unsafe { syscall(NR_CLONE, 17, 0, 0, 0) }; // fork semantics, SIGCHLD
    if child == 0 {
        exec_child(pipe[0], pipe[1], path, argv, env);
    }
    steps[1] = child as i32;
    steps[2] = close(pipe[1] as usize) as i32;
    if child > 0 {
        // Drain the child channel independently before the consuming wait. A failed
        // wait copyout must not discard the child's setup errno or actual stdout.
        if steps[2] == 0 {
            let mut used = 0;
            while used < bytes.len() {
                let n = unsafe {
                    syscall(
                        NR_READ,
                        pipe[0] as usize,
                        bytes[used..].as_mut_ptr() as usize,
                        bytes.len() - used,
                        0,
                    )
                };
                if n <= 0 {
                    steps[5] = if n == 0 { used as i32 } else { n as i32 };
                    break;
                }
                used += n as usize;
            }
        }
        let mut status: i32 = 0;
        steps[3] =
            unsafe { syscall(NR_WAIT4, child as usize, (&raw mut status) as usize, 0, 0) } as i32;
        if steps[3] == child as i32 {
            steps[4] = status;
        }
    }
    steps[6] = close(pipe[0] as usize) as i32;
}
