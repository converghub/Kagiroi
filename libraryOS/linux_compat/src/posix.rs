extern crate alloc;

use crate::fd_registry::{FdTarget, NativeFdOp};
#[cfg(all(not(test), not(target_os = "macos")))]
use abi::namespace::NamespaceConfig;
use abi::namespace::NamespaceId;
use alloc::vec::Vec;
use libos_common::fs::{self, FileSystem, O_CREATE, O_READ, O_TRUNC, O_WRITE};
use libos_common::ipc::epoll::{Epoll, EpollItem};
use libos_common::{Error, Result, STDERR_FD, STDIN_FD, STDOUT_FD};
#[cfg(all(not(test), not(target_os = "macos")))]
use spin::Mutex;

#[cfg(all(not(test), not(target_os = "macos")))]
fn current_fs_namespace() -> NamespaceId {
    static CACHE: Mutex<Option<NamespaceId>> = Mutex::new(None);
    let mut guard = CACHE.lock();
    if let Some(id) = *guard {
        return id;
    }
    let cfg = crate::exo_namespace_query(0).unwrap_or_else(|_| NamespaceConfig::root());
    *guard = Some(cfg.fs);
    cfg.fs
}

#[cfg(any(test, target_os = "macos"))]
fn current_fs_namespace() -> NamespaceId {
    NamespaceId::root()
}

pub fn open(path: &str, flags: u32) -> Result<i32> {
    let ns = current_fs_namespace();
    let fs_fd = fs::global_fs().open_for_namespace(path, flags, ns)?;
    match crate::fd_registry::register_fs(fs_fd) {
        Ok(external_fd) => Ok(external_fd),
        Err(err) => {
            let _ = fs::global_fs().close(fs_fd);
            Err(err)
        }
    }
}

pub fn close(fd: i32) -> Result<()> {
    if fd <= 2 {
        return Ok(());
    }
    match crate::fd_registry::resolve(fd) {
        Ok(FdTarget::NativeIpc(_)) => crate::fd_close(fd),
        Ok(FdTarget::Fs(fs_fd)) => {
            fs::global_fs().close(fs_fd)?;
            let _ = crate::fd_registry::unregister(fd)?;
            Ok(())
        }
        Ok(FdTarget::RawHost(raw_fd)) => {
            crate::raw_linux_syscall::raw_host_close(raw_fd)?;
            let _ = crate::fd_registry::unregister(fd)?;
            Ok(())
        }
        Ok(FdTarget::Stdio(_)) => Ok(()),
        Err(Error::NotFound) => Err(Error::NotFound),
        Err(err) => Err(err),
    }
}

pub fn read(fd: i32, buf: &mut [u8]) -> Result<usize> {
    if fd == STDIN_FD {
        if buf.is_empty() {
            return Ok(0);
        }
        return crate::sys_read(fd, buf.as_mut_ptr(), buf.len());
    }
    if fd >= 3 {
        match crate::fd_read_native_op(fd, buf) {
            NativeFdOp::Native(result) => return result,
            NativeFdOp::NotNative => {}
        }
        match crate::fd_registry::resolve(fd) {
            Ok(FdTarget::Fs(fs_fd)) => {
                return FileSystem::read(fs::global_fs(), fs_fd, buf);
            }
            Ok(FdTarget::RawHost(raw_fd)) => {
                return crate::raw_linux_syscall::raw_host_read(raw_fd, buf);
            }
            Ok(FdTarget::Stdio(_)) | Ok(FdTarget::NativeIpc(_)) => {
                return Err(Error::InvalidArgument);
            }
            Err(Error::NotFound) => return Err(Error::NotFound),
            Err(err) => return Err(err),
        }
    }
    FileSystem::read(fs::global_fs(), fd, buf)
}

pub fn write(fd: i32, buf: &[u8]) -> Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    if fd == STDOUT_FD || fd == STDERR_FD {
        return crate::sys_write(fd, buf.as_ptr(), buf.len());
    }
    if fd >= 3 {
        match crate::fd_write_native_op(fd, buf) {
            NativeFdOp::Native(result) => return result,
            NativeFdOp::NotNative => {}
        }
        match crate::fd_registry::resolve(fd) {
            Ok(FdTarget::Fs(fs_fd)) => {
                return FileSystem::write(fs::global_fs(), fs_fd, buf);
            }
            Ok(FdTarget::RawHost(raw_fd)) => {
                return crate::raw_linux_syscall::raw_host_write(raw_fd, buf);
            }
            Ok(FdTarget::Stdio(_)) | Ok(FdTarget::NativeIpc(_)) => {
                return Err(Error::InvalidArgument);
            }
            Err(Error::NotFound) => return Err(Error::NotFound),
            Err(err) => return Err(err),
        }
    }
    FileSystem::write(fs::global_fs(), fd, buf)
}

pub fn open_readonly(path: &str) -> Result<i32> {
    open(path, O_READ)
}

pub fn open_write(path: &str, create: bool, trunc: bool) -> Result<i32> {
    let mut flags = O_WRITE;
    if create {
        flags |= O_CREATE;
    }
    if trunc {
        flags |= O_TRUNC;
    }
    open(path, flags)
}

pub fn write_all(path: &str, buf: &[u8]) -> Result<()> {
    let fd = open_write(path, true, true)?;
    let _ = write(fd, buf).map_err(|_| Error::IOError)?;
    close(fd)
}

// ---- Kagiroi-native IPC helpers (pipe/epoll/local socket) ----

pub fn pipe() -> Result<(i32, i32)> {
    crate::pipe_create()
}

pub fn socketpair() -> Result<(i32, i32)> {
    crate::socketpair_create()
}

pub fn epoll_create() -> Epoll {
    crate::epoll_create()
}

pub fn epoll_ctl_add(ep: &mut Epoll, fd: i32, events: u32) -> Result<()> {
    crate::epoll_add(ep, fd, events)
}

pub fn epoll_ctl_del(ep: &mut Epoll, fd: i32) -> Result<()> {
    crate::epoll_del(ep, fd)
}

pub fn epoll_wait(ep: &Epoll) -> Result<Vec<EpollItem>> {
    crate::epoll_wait(ep)
}

pub fn epoll_in_out() -> (u32, u32) {
    crate::epoll_in_out()
}

pub fn waitpid(pid: u32, nohang: bool) -> Result<Option<i32>> {
    crate::waitpid(pid, nohang)
}
