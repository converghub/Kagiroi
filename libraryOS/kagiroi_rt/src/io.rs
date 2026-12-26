use abi::syscall::{SYS_ROUTE_SET, SYS_WRITE};

#[inline(always)]
pub fn route_set(route: usize) -> crate::RtResult<()> {
    crate::sys::syscall1(SYS_ROUTE_SET, route).map(|_| ())
}

#[inline(always)]
pub fn write(fd: usize, bytes: &[u8]) -> crate::RtResult<usize> {
    crate::sys::syscall3(SYS_WRITE, fd, bytes.as_ptr() as usize, bytes.len())
}
