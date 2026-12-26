extern crate alloc;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};
use spin::Mutex;

use crate::{Error, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FdTarget {
    Stdio(i32),
    NativeIpc(i32),
    Fs(i32),
    RawHost(i32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)]
pub(crate) enum FdTargetKind {
    Stdio,
    NativeIpc,
    Fs,
    RawHost,
}

impl FdTarget {
    #[allow(dead_code)]
    fn kind(self) -> FdTargetKind {
        match self {
            FdTarget::Stdio(_) => FdTargetKind::Stdio,
            FdTarget::NativeIpc(_) => FdTargetKind::NativeIpc,
            FdTarget::Fs(_) => FdTargetKind::Fs,
            FdTarget::RawHost(_) => FdTargetKind::RawHost,
        }
    }
}

pub(crate) enum NativeFdOp<T> {
    Native(Result<T>),
    NotNative,
}

#[derive(Clone, Copy)]
struct FdEntry {
    external_fd: i32,
    target: FdTarget,
}

struct FdRegistry {
    next_fd: i32,
    entries: Vec<Option<FdEntry>>,
}

impl FdRegistry {
    fn new() -> Self {
        Self {
            next_fd: 3,
            entries: Vec::new(),
        }
    }

    fn insert(&mut self, target: FdTarget) -> Result<i32> {
        let fd = self.next_fd;
        self.next_fd = self.next_fd.checked_add(1).ok_or(Error::IOError)?;
        self.insert_exact(fd, target)
    }

    fn insert_min(&mut self, min_fd: i32, target: FdTarget) -> Result<i32> {
        if min_fd < 0 {
            return Err(Error::InvalidArgument);
        }
        let min_fd = min_fd.max(3);
        let mut fd = min_fd;
        loop {
            if self.get(fd).is_err() {
                break;
            }
            fd = fd.checked_add(1).ok_or(Error::IOError)?;
        }
        if fd >= self.next_fd {
            self.next_fd = fd.checked_add(1).ok_or(Error::IOError)?;
        }
        self.insert_exact(fd, target)
    }

    fn insert_exact(&mut self, fd: i32, target: FdTarget) -> Result<i32> {
        if fd < 0 {
            return Err(Error::InvalidArgument);
        }
        if self.get(fd).is_ok() {
            return Err(Error::InvalidArgument);
        }
        let entry = FdEntry {
            external_fd: fd,
            target,
        };
        if let Some(slot) = self.entries.iter_mut().find(|e| e.is_none()) {
            *slot = Some(entry);
        } else {
            self.entries.push(Some(entry));
        }
        Ok(fd)
    }

    fn get(&self, fd: i32) -> Result<FdTarget> {
        match fd {
            0..=2 => return Ok(FdTarget::Stdio(fd)),
            _ if fd < 0 => return Err(Error::InvalidArgument),
            _ => {}
        }
        for entry in self.entries.iter().flatten() {
            if entry.external_fd == fd {
                return Ok(entry.target);
            }
        }
        Err(Error::NotFound)
    }

    fn remove(&mut self, fd: i32) -> Result<FdTarget> {
        if fd < 0 {
            return Err(Error::InvalidArgument);
        }
        if fd <= 2 {
            return Ok(FdTarget::Stdio(fd));
        }
        for entry in self.entries.iter_mut() {
            if entry
                .as_ref()
                .map(|entry| entry.external_fd == fd)
                .unwrap_or(false)
            {
                return Ok(entry.take().expect("entry checked above").target);
            }
        }
        Err(Error::NotFound)
    }
}

static FD_REGISTRY: Mutex<Option<FdRegistry>> = Mutex::new(None);
static RAW_HOST_REGISTER_FAIL_COUNTDOWN: AtomicUsize = AtomicUsize::new(0);

fn with_registry<T>(f: impl FnOnce(&mut FdRegistry) -> Result<T>) -> Result<T> {
    let mut guard = FD_REGISTRY.lock();
    if guard.is_none() {
        *guard = Some(FdRegistry::new());
    }
    f(guard.as_mut().ok_or(Error::IOError)?)
}

pub(crate) fn register_native_ipc(inner_fd: i32) -> Result<i32> {
    with_registry(|registry| registry.insert(FdTarget::NativeIpc(inner_fd)))
}

pub(crate) fn register_native_ipc_min(inner_fd: i32, min_fd: i32) -> Result<i32> {
    with_registry(|registry| registry.insert_min(min_fd, FdTarget::NativeIpc(inner_fd)))
}

pub(crate) fn register_fs(inner_fd: i32) -> Result<i32> {
    with_registry(|registry| registry.insert(FdTarget::Fs(inner_fd)))
}

fn consume_raw_host_register_failpoint() -> bool {
    RAW_HOST_REGISTER_FAIL_COUNTDOWN
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |count| {
            if count == 0 { None } else { Some(count - 1) }
        })
        .is_ok()
}

pub(crate) fn register_raw_host(inner_fd: i32) -> Result<i32> {
    if inner_fd < 0 {
        return Err(Error::InvalidArgument);
    }
    if consume_raw_host_register_failpoint() {
        return Err(Error::IOError);
    }
    with_registry(|registry| registry.insert(FdTarget::RawHost(inner_fd)))
}

pub(crate) fn register_raw_host_min(inner_fd: i32, min_fd: i32) -> Result<i32> {
    if inner_fd < 0 {
        return Err(Error::InvalidArgument);
    }
    if consume_raw_host_register_failpoint() {
        return Err(Error::IOError);
    }
    with_registry(|registry| registry.insert_min(min_fd, FdTarget::RawHost(inner_fd)))
}

/// Point registry descriptor `fd` at another raw host descriptor (a native
/// socket's listener takes its place, stage U-3); the previous one.
pub(crate) fn rebind_raw_host(fd: i32, inner_fd: i32) -> Result<i32> {
    with_registry(|registry| {
        for entry in registry.entries.iter_mut().flatten() {
            if entry.external_fd == fd {
                let FdTarget::RawHost(old) = entry.target else {
                    return Err(Error::InvalidArgument);
                };
                entry.target = FdTarget::RawHost(inner_fd);
                return Ok(old);
            }
        }
        Err(Error::NotFound)
    })
}

pub(crate) fn resolve(fd: i32) -> Result<FdTarget> {
    with_registry(|registry| registry.get(fd))
}

pub(crate) fn unregister(fd: i32) -> Result<FdTarget> {
    with_registry(|registry| registry.remove(fd))
}

#[allow(dead_code)]
pub(crate) fn target_kind(fd: i32) -> Result<FdTargetKind> {
    resolve(fd).map(FdTarget::kind)
}

#[cfg(target_os = "linux")]
pub(crate) fn set_raw_host_register_failpoint_for_test(failures: usize) {
    RAW_HOST_REGISTER_FAIL_COUNTDOWN.store(failures, Ordering::SeqCst);
}

pub(crate) fn reset_for_test() {
    let mut guard = FD_REGISTRY.lock();
    *guard = Some(FdRegistry::new());
    RAW_HOST_REGISTER_FAIL_COUNTDOWN.store(0, Ordering::SeqCst);
}

pub(crate) fn native_fd(fd: i32) -> Result<i32> {
    match resolve(fd)? {
        FdTarget::NativeIpc(inner_fd) => Ok(inner_fd),
        _ => Err(Error::NotFound),
    }
}

pub(crate) fn raw_host_fd(fd: i32) -> Result<i32> {
    match resolve(fd)? {
        FdTarget::RawHost(inner_fd) => Ok(inner_fd),
        _ => Err(Error::InvalidArgument),
    }
}

pub(crate) fn raw_host_or_stdio_fd(fd: i32) -> Result<i32> {
    match resolve(fd)? {
        FdTarget::RawHost(inner_fd) | FdTarget::Stdio(inner_fd) => Ok(inner_fd),
        _ => Err(Error::InvalidArgument),
    }
}

pub(crate) fn native_fd_op<T>(fd: i32, f: impl FnOnce(i32) -> Result<T>) -> NativeFdOp<T> {
    match resolve(fd) {
        Ok(FdTarget::NativeIpc(inner_fd)) => NativeFdOp::Native(f(inner_fd)),
        Ok(_) | Err(Error::NotFound) => NativeFdOp::NotNative,
        Err(err) => NativeFdOp::Native(Err(err)),
    }
}
