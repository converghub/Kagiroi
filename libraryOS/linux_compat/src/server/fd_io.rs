use crate::Result;

#[derive(Default)]
pub struct LinuxFdIo;

impl LinuxFdIo {
    #[inline]
    pub fn read(&self, fd: i32, buf: &mut [u8]) -> Result<usize> {
        crate::posix::read(fd, buf)
    }

    #[inline]
    pub fn write(&self, fd: i32, buf: &[u8]) -> Result<usize> {
        crate::posix::write(fd, buf)
    }

    #[inline]
    pub fn close(&self, fd: i32) -> Result<()> {
        crate::posix::close(fd)
    }
}
