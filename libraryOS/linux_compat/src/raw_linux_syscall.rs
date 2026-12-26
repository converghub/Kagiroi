// The browser process ABI uses the asm-generic syscall numbers with Wasm linear-memory offsets.
use crate::Result;
use crate::api::errno_translate;
use crate::arch::{linux_abi_syscall1, linux_abi_syscall3};

#[cfg(not(any(
    target_arch = "aarch64",
    target_arch = "x86_64",
    target_arch = "wasm32"
)))]
compile_error!("linux_compat raw Linux syscall constants are unavailable on this target");

#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_OPENAT: usize = 56;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_READ: usize = 63;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_PREAD64: usize = 67;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_WRITE: usize = 64;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_CLOCK_GETTIME: usize = 113;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_CLOCK_GETTIME: usize = 228;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_CLOSE: usize = 57;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_GETPID: usize = 172;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_EXIT: usize = 93;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_FCNTL: usize = 25;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
#[allow(dead_code)]
pub(crate) const NR_PPOLL: usize = 73;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_MMAP: usize = 222;
#[cfg(any(target_arch = "aarch64", target_arch = "wasm32"))]
pub(crate) const NR_MUNMAP: usize = 215;

#[cfg(target_arch = "x86_64")]
pub(crate) const NR_OPENAT: usize = 257;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_READ: usize = 0;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_PREAD64: usize = 17;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_WRITE: usize = 1;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_CLOSE: usize = 3;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_GETPID: usize = 39;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_EXIT: usize = 60;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_FCNTL: usize = 72;
#[cfg(target_arch = "x86_64")]
#[allow(dead_code)]
pub(crate) const NR_PPOLL: usize = 271;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_MMAP: usize = 9;
#[cfg(target_arch = "x86_64")]
pub(crate) const NR_MUNMAP: usize = 11;

#[inline]
pub(crate) fn raw_host_read(fd: i32, buf: &mut [u8]) -> Result<usize> {
    let ret =
        unsafe { linux_abi_syscall3(NR_READ, fd as usize, buf.as_mut_ptr() as usize, buf.len()) };
    errno_translate(ret)
}

#[inline]
pub(crate) fn raw_host_write(fd: i32, buf: &[u8]) -> Result<usize> {
    let ret =
        unsafe { linux_abi_syscall3(NR_WRITE, fd as usize, buf.as_ptr() as usize, buf.len()) };
    errno_translate(ret)
}

#[inline]
pub(crate) fn raw_host_close(fd: i32) -> Result<()> {
    let ret = unsafe { linux_abi_syscall1(NR_CLOSE, fd as usize) };
    errno_translate(ret).map(|_| ())
}

#[inline]
pub(crate) fn raw_host_fcntl(fd: i32, cmd: i32, arg: usize) -> Result<usize> {
    let ret = unsafe { linux_abi_syscall3(NR_FCNTL, fd as usize, cmd as usize, arg) };
    errno_translate(ret)
}
