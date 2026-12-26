use crate::Result;

#[derive(Default)]
pub struct UnixSocketRegistry;

impl UnixSocketRegistry {
    #[inline]
    pub fn socket_stream(&self, nonblock: bool, cloexec: bool) -> Result<i32> {
        crate::unix_socket::socket_stream(nonblock, cloexec)
    }

    #[inline]
    pub fn bind(&self, fd: i32, path: &str) -> Result<()> {
        crate::unix_socket::bind(fd, path)
    }

    #[inline]
    pub fn listen(&self, fd: i32, backlog: i32) -> Result<()> {
        crate::unix_socket::listen(fd, backlog)
    }

    #[inline]
    pub fn connect(&self, fd: i32, path: &str) -> Result<()> {
        crate::unix_socket::connect(fd, path)
    }

    #[inline]
    pub fn accept4(&self, fd: i32, nonblock: bool, cloexec: bool) -> Result<i32> {
        crate::unix_socket::accept(fd, nonblock, cloexec)
    }
}
