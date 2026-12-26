#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(not(test), no_std)]

#[cfg(test)]
extern crate std;

use abi::errno::{EACCES, EAGAIN, EBADF, EBUSY, EEXIST, EINVAL, ENOENT, ENOMEM, ENOSYS, EPERM};
#[cfg(not(test))]
use abi::namespace::NamespaceConfig;
use abi::namespace::NamespaceId;
use kagiroi_rt::sys as rt_sys;
use libos_common::fs::{self, FileSystem, O_CREATE, O_READ, O_TRUNC, O_WRITE};
use libos_common::{Error, Result, STDERR_FD, STDIN_FD, STDOUT_FD, SYS_EXIT};
#[cfg(not(test))]
use libos_common::{SYS_READ, SYS_WRITE};
use spin::Mutex;

pub mod foreign_boundary;
pub mod pe_image;
pub use libos_common::query_telemetry;

pub const ERROR_SUCCESS: u32 = 0;
pub const ERROR_FILE_NOT_FOUND: u32 = 2;
pub const ERROR_ACCESS_DENIED: u32 = 5;
pub const ERROR_INVALID_HANDLE: u32 = 6;
pub const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
pub const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;
pub const ERROR_INVALID_PARAMETER: u32 = 87;
pub const ERROR_BUSY: u32 = 170;
pub const ERROR_ALREADY_EXISTS: u32 = 183;
pub const ERROR_IO_DEVICE: u32 = 1117;
pub const ERROR_RETRY: u32 = 1237;
const WINDOWS_EPOCH_OFFSET_100NS: u64 = 116_444_736_000_000_000;
const HUNDRED_NS_PER_MS: u64 = 10_000;

static LAST_ERROR: Mutex<u32> = Mutex::new(ERROR_SUCCESS);

#[inline(always)]
fn set_last_error(value: u32) {
    *LAST_ERROR.lock() = value;
}

#[inline(always)]
pub fn get_last_error() -> u32 {
    *LAST_ERROR.lock()
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
#[repr(C)]
pub struct FileTime {
    pub low_date_time: u32,
    pub high_date_time: u32,
}

impl FileTime {
    #[inline(always)]
    pub const fn from_ticks_100ns(ticks_100ns: u64) -> Self {
        Self {
            low_date_time: ticks_100ns as u32,
            high_date_time: (ticks_100ns >> 32) as u32,
        }
    }

    #[inline(always)]
    pub const fn as_ticks_100ns(self) -> u64 {
        ((self.high_date_time as u64) << 32) | self.low_date_time as u64
    }
}

#[inline(always)]
pub const fn file_time_from_unix_ms(unix_ms: u64) -> FileTime {
    FileTime::from_ticks_100ns(
        WINDOWS_EPOCH_OFFSET_100NS.saturating_add(unix_ms.saturating_mul(HUNDRED_NS_PER_MS)),
    )
}

#[cfg(test)]
static SYSTEM_TIME_MS_HOOK: Mutex<Option<fn() -> u64>> = Mutex::new(None);

#[cfg(test)]
pub fn set_system_time_ms_hook(hook: Option<fn() -> u64>) {
    *SYSTEM_TIME_MS_HOOK.lock() = hook;
}

#[inline(always)]
fn current_time_ms() -> u64 {
    #[cfg(test)]
    if let Some(hook) = *SYSTEM_TIME_MS_HOOK.lock() {
        return hook();
    }

    query_telemetry()
        .map(|telemetry| telemetry.scheduler_ticks)
        .unwrap_or(0)
}

#[inline(always)]
pub fn get_system_time_as_file_time() -> FileTime {
    let file_time = file_time_from_unix_ms(current_time_ms());
    set_last_error(ERROR_SUCCESS);
    file_time
}

#[inline(always)]
pub fn errno_to_win32(errno: i32) -> u32 {
    match errno as isize {
        0 => ERROR_SUCCESS,
        ENOENT => ERROR_FILE_NOT_FOUND,
        EPERM | EACCES => ERROR_ACCESS_DENIED,
        EBADF => ERROR_INVALID_HANDLE,
        EINVAL => ERROR_INVALID_PARAMETER,
        EAGAIN => ERROR_RETRY,
        ENOMEM => ERROR_NOT_ENOUGH_MEMORY,
        EBUSY => ERROR_BUSY,
        EEXIST => ERROR_ALREADY_EXISTS,
        ENOSYS => ERROR_CALL_NOT_IMPLEMENTED,
        _ => ERROR_IO_DEVICE,
    }
}

#[inline(always)]
pub fn status_to_win32(status: rt_sys::Status) -> u32 {
    errno_to_win32(status.errno)
}

pub fn issue_winapi_foreign_call_receipt(
    call_id: u64,
    trace_id: u128,
    ptr: libos_common::foreign_boundary::GuestPtrV1,
    status_code: i32,
) -> core::result::Result<
    libos_common::foreign_boundary::ForeignCallReceiptV1,
    libos_common::foreign_boundary::ForeignBoundaryError,
> {
    libos_common::foreign_boundary::issue_foreign_call_receipt(
        call_id,
        trace_id,
        ptr,
        libos_common::foreign_boundary::BorrowCapturePolicyV1::borrow_only(
            libos_common::foreign_boundary::ForeignAbiKind::WinApi,
            ptr.len.max(1),
        ),
        status_code,
    )
}

#[inline(always)]
fn error_to_win32(err: Error) -> u32 {
    match err {
        Error::InvalidArgument => ERROR_INVALID_PARAMETER,
        Error::PermissionDenied => ERROR_ACCESS_DENIED,
        Error::NotFound => ERROR_FILE_NOT_FOUND,
        Error::WouldBlock => ERROR_RETRY,
        Error::IOError => ERROR_IO_DEVICE,
    }
}

#[inline(always)]
#[cfg(not(test))]
fn status_to_error(status: rt_sys::Status) -> Error {
    match status.errno as isize {
        EPERM | EACCES => Error::PermissionDenied,
        ENOENT => Error::NotFound,
        EINVAL => Error::InvalidArgument,
        EAGAIN => Error::WouldBlock,
        _ => Error::IOError,
    }
}

#[inline(always)]
fn with_last_error<T>(result: Result<T>) -> Result<T> {
    match result {
        Ok(value) => {
            set_last_error(ERROR_SUCCESS);
            Ok(value)
        }
        Err(err) => {
            set_last_error(error_to_win32(err));
            Err(err)
        }
    }
}

#[inline(always)]
fn invalid_handle<T>() -> Result<T> {
    set_last_error(ERROR_INVALID_HANDLE);
    Err(Error::InvalidArgument)
}

#[inline(always)]
#[cfg(not(test))]
fn map_rt_result<T>(ret: rt_sys::RtResult<T>) -> Result<T> {
    match ret {
        Ok(v) => {
            set_last_error(ERROR_SUCCESS);
            Ok(v)
        }
        Err(status) => {
            set_last_error(status_to_win32(status));
            Err(status_to_error(status))
        }
    }
}

#[cfg(not(test))]
fn current_fs_namespace() -> NamespaceId {
    static CACHE: Mutex<Option<NamespaceId>> = Mutex::new(None);
    let mut guard = CACHE.lock();
    if let Some(id) = *guard {
        return id;
    }
    let mut info = NamespaceConfig::root();
    if rt_sys::syscall3(
        libos_common::SYS_EXO_NAMESPACE_QUERY,
        0,
        &mut info as *mut NamespaceConfig as usize,
        core::mem::size_of::<NamespaceConfig>(),
    )
    .is_ok()
    {
        *guard = Some(info.fs);
        info.fs
    } else {
        NamespaceId::root()
    }
}

#[cfg(test)]
fn current_fs_namespace() -> NamespaceId {
    NamespaceId::root()
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum HandleKind {
    Invalid = 0,
    Std = 1,
    File = 2,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Handle(u64);

impl Handle {
    const KIND_SHIFT: u64 = 56;
    const VALUE_MASK: u64 = (1u64 << Self::KIND_SHIFT) - 1;

    #[inline(always)]
    pub const fn from_parts(kind: HandleKind, value: u64) -> Self {
        Self(((kind as u64) << Self::KIND_SHIFT) | (value & Self::VALUE_MASK))
    }

    #[inline(always)]
    pub const fn kind(self) -> HandleKind {
        match ((self.0 >> Self::KIND_SHIFT) & 0xFF) as u8 {
            1 => HandleKind::Std,
            2 => HandleKind::File,
            _ => HandleKind::Invalid,
        }
    }

    #[inline(always)]
    pub const fn value(self) -> u64 {
        self.0 & Self::VALUE_MASK
    }

    #[inline(always)]
    pub const fn raw(self) -> i32 {
        self.value() as i32
    }

    #[inline(always)]
    const fn std(fd: i32) -> Self {
        Self::from_parts(HandleKind::Std, fd as u64)
    }

    #[inline(always)]
    const fn file(fd: i32) -> Self {
        Self::from_parts(HandleKind::File, fd as u64)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StdHandle {
    Input,
    Output,
    Error,
}

impl StdHandle {
    #[inline(always)]
    fn index(self) -> usize {
        match self {
            StdHandle::Input => 0,
            StdHandle::Output => 1,
            StdHandle::Error => 2,
        }
    }
}

static STD_HANDLES: Mutex<[Handle; 3]> = Mutex::new([
    Handle::std(STDIN_FD),
    Handle::std(STDOUT_FD),
    Handle::std(STDERR_FD),
]);

#[inline(always)]
pub fn get_std_handle(which: StdHandle) -> Handle {
    STD_HANDLES.lock()[which.index()]
}

pub fn write_console(buffer: &[u8]) -> Result<usize> {
    write_console_handle(get_std_handle(StdHandle::Output), buffer)
}

fn write_handle_internal(handle: Handle, buffer: &[u8]) -> Result<usize> {
    if buffer.is_empty() {
        set_last_error(ERROR_SUCCESS);
        return Ok(0);
    }
    match handle.kind() {
        HandleKind::Std => {
            let fd = handle.raw();
            if fd != STDOUT_FD && fd != STDERR_FD {
                return invalid_handle();
            }
            #[cfg(test)]
            {
                set_last_error(ERROR_SUCCESS);
                Ok(buffer.len())
            }
            #[cfg(not(test))]
            {
                map_rt_result(rt_sys::syscall3(
                    SYS_WRITE,
                    fd as usize,
                    buffer.as_ptr() as usize,
                    buffer.len(),
                ))
            }
        }
        HandleKind::File => {
            with_last_error(FileSystem::write(fs::global_fs(), handle.raw(), buffer))
        }
        HandleKind::Invalid => invalid_handle(),
    }
}

pub fn write_console_handle(handle: Handle, buffer: &[u8]) -> Result<usize> {
    write_handle_internal(handle, buffer)
}

pub fn read_console(buffer: &mut [u8]) -> Result<usize> {
    read_console_handle(get_std_handle(StdHandle::Input), buffer)
}

fn read_handle_internal(handle: Handle, buffer: &mut [u8]) -> Result<usize> {
    if buffer.is_empty() {
        set_last_error(ERROR_SUCCESS);
        return Ok(0);
    }
    match handle.kind() {
        HandleKind::Std => {
            let fd = handle.raw();
            if fd != STDIN_FD {
                return invalid_handle();
            }
            #[cfg(test)]
            {
                set_last_error(ERROR_SUCCESS);
                Ok(0)
            }
            #[cfg(not(test))]
            {
                map_rt_result(rt_sys::syscall3(
                    SYS_READ,
                    fd as usize,
                    buffer.as_mut_ptr() as usize,
                    buffer.len(),
                ))
            }
        }
        HandleKind::File => {
            with_last_error(FileSystem::read(fs::global_fs(), handle.raw(), buffer))
        }
        HandleKind::Invalid => invalid_handle(),
    }
}

pub fn read_console_handle(handle: Handle, buffer: &mut [u8]) -> Result<usize> {
    read_handle_internal(handle, buffer)
}

pub fn write_file(handle: Handle, buffer: &[u8]) -> Result<usize> {
    write_handle_internal(handle, buffer)
}

pub fn read_file(handle: Handle, buffer: &mut [u8]) -> Result<usize> {
    read_handle_internal(handle, buffer)
}

pub fn close_handle(handle: Handle) -> Result<()> {
    match handle.kind() {
        HandleKind::Std => {
            set_last_error(ERROR_SUCCESS);
            Ok(())
        }
        HandleKind::File => match FileSystem::close(fs::global_fs(), handle.raw()) {
            Ok(()) => {
                set_last_error(ERROR_SUCCESS);
                Ok(())
            }
            Err(Error::NotFound) | Err(Error::InvalidArgument) => invalid_handle(),
            Err(err) => {
                set_last_error(error_to_win32(err));
                Err(err)
            }
        },
        HandleKind::Invalid => invalid_handle(),
    }
}

pub fn exit_process(exit_code: i32) -> ! {
    let _ = rt_sys::syscall1(SYS_EXIT, exit_code as usize);
    loop {
        core::hint::spin_loop();
    }
}

pub enum DesiredAccess {
    Read,
    Write,
    ReadWrite,
}

pub enum CreationDisposition {
    OpenExisting,
    CreateAlways,
    CreateNew,
    TruncateExisting,
}

pub fn create_file(
    path: &str,
    access: DesiredAccess,
    disposition: CreationDisposition,
) -> Result<Handle> {
    let mut flags = 0u32;
    match access {
        DesiredAccess::Read => flags |= O_READ,
        DesiredAccess::Write => flags |= O_WRITE,
        DesiredAccess::ReadWrite => {
            flags |= O_READ;
            flags |= O_WRITE;
        }
    }

    match disposition {
        CreationDisposition::OpenExisting => {}
        CreationDisposition::CreateAlways => {
            flags |= O_CREATE;
            flags |= O_TRUNC;
        }
        CreationDisposition::CreateNew => {
            let ns = current_fs_namespace();
            if fs::global_fs()
                .list_for_namespace(ns)
                .iter()
                .any(|rec| rec.name.as_str() == path)
            {
                set_last_error(ERROR_ALREADY_EXISTS);
                return Err(Error::IOError);
            }
            flags |= O_CREATE;
        }
        CreationDisposition::TruncateExisting => {
            flags |= O_TRUNC;
        }
    }

    let ns = current_fs_namespace();
    with_last_error(
        fs::global_fs()
            .open_for_namespace(path, flags, ns)
            .map(Handle::file),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn std_handle_mapping() {
        let _guard = TEST_LOCK.lock();
        assert_eq!(get_std_handle(StdHandle::Input).raw(), STDIN_FD);
        assert_eq!(get_std_handle(StdHandle::Output).raw(), STDOUT_FD);
        assert_eq!(get_std_handle(StdHandle::Error).raw(), STDERR_FD);
    }

    #[test]
    fn write_console_returns_len() {
        let _guard = TEST_LOCK.lock();
        let msg = b"hello windows compat";
        let written = write_console_handle(get_std_handle(StdHandle::Output), msg).unwrap();
        assert_eq!(written, msg.len());
    }

    #[test]
    fn create_write_read_file_roundtrip() {
        let _guard = TEST_LOCK.lock();
        let fs_inst = fs::global_fs();
        fs_inst.clear();

        let handle = create_file(
            "win_test.txt",
            DesiredAccess::ReadWrite,
            CreationDisposition::CreateAlways,
        )
        .unwrap();
        write_file(handle, b"hello").unwrap();
        close_handle(handle).unwrap();

        let handle = create_file(
            "win_test.txt",
            DesiredAccess::Read,
            CreationDisposition::OpenExisting,
        )
        .unwrap();
        let mut buf = [0u8; 8];
        let read = read_file(handle, &mut buf).unwrap();
        assert_eq!(&buf[..read], b"hello");
        close_handle(handle).unwrap();
    }

    #[test]
    fn file_time_from_unix_ms_preserves_windows_epoch_offset() {
        let _guard = TEST_LOCK.lock();
        let actual = file_time_from_unix_ms(0);
        assert_eq!(actual.as_ticks_100ns(), WINDOWS_EPOCH_OFFSET_100NS);
    }

    #[test]
    fn get_system_time_as_file_time_uses_test_hook() {
        let _guard = TEST_LOCK.lock();
        set_system_time_ms_hook(Some(|| 1_234));
        let actual = get_system_time_as_file_time();
        set_system_time_ms_hook(None);
        assert_eq!(
            actual.as_ticks_100ns(),
            WINDOWS_EPOCH_OFFSET_100NS + 1_234 * HUNDRED_NS_PER_MS
        );
        assert_eq!(get_last_error(), ERROR_SUCCESS);
    }

    #[test]
    fn winapi_foreign_call_receipt_requires_trace_bound_copy_free_borrow() {
        let _guard = TEST_LOCK.lock();
        let ptr = libos_common::foreign_boundary::GuestPtrV1::new(
            0x8000,
            64,
            8,
            libos_common::foreign_boundary::FOREIGN_PTR_BORROW_WRITE
                | libos_common::foreign_boundary::FOREIGN_PTR_SHARED_VIEW
                | libos_common::foreign_boundary::FOREIGN_PTR_COPY_FREE,
        );

        assert_eq!(
            issue_winapi_foreign_call_receipt(9, 0, ptr, 0),
            Err(libos_common::foreign_boundary::ForeignBoundaryError::TraceMissing)
        );

        let receipt = issue_winapi_foreign_call_receipt(9, 0x9876, ptr, 0).unwrap();
        assert_eq!(
            receipt.abi,
            libos_common::foreign_boundary::ForeignAbiKind::WinApi as u32
        );
        assert_eq!(receipt.guest_addr, 0x8000);
        assert_ne!(receipt.evidence_digest, 0);
    }

    #[test]
    fn typed_handle_roundtrip_preserves_kind_and_value() {
        let _guard = TEST_LOCK.lock();
        let std_handle = Handle::from_parts(HandleKind::Std, STDOUT_FD as u64);
        assert_eq!(std_handle.kind(), HandleKind::Std);
        assert_eq!(std_handle.value(), STDOUT_FD as u64);
        assert_eq!(std_handle.raw(), STDOUT_FD);

        let file_handle = Handle::from_parts(HandleKind::File, 42);
        assert_eq!(file_handle.kind(), HandleKind::File);
        assert_eq!(file_handle.value(), 42);
        assert_eq!(file_handle.raw(), 42);
    }

    #[test]
    fn close_handle_distinguishes_std_and_file_handles() {
        let _guard = TEST_LOCK.lock();
        let fs_inst = fs::global_fs();
        fs_inst.clear();

        let std_out = get_std_handle(StdHandle::Output);
        close_handle(std_out).unwrap();
        assert_eq!(get_last_error(), ERROR_SUCCESS);

        let file = create_file(
            "close_semantics.txt",
            DesiredAccess::ReadWrite,
            CreationDisposition::CreateAlways,
        )
        .unwrap();
        close_handle(file).unwrap();
        assert_eq!(get_last_error(), ERROR_SUCCESS);

        let second_close = close_handle(file);
        assert!(second_close.is_err());
        assert_eq!(get_last_error(), ERROR_INVALID_HANDLE);
    }

    #[test]
    fn last_error_maps_errno_and_status_to_win32() {
        let _guard = TEST_LOCK.lock();
        assert_eq!(errno_to_win32(ENOENT as i32), ERROR_FILE_NOT_FOUND);
        assert_eq!(errno_to_win32(EACCES as i32), ERROR_ACCESS_DENIED);
        assert_eq!(errno_to_win32(EINVAL as i32), ERROR_INVALID_PARAMETER);

        let status = rt_sys::Status::err(EBADF as i32, rt_sys::STATUS_FLAG_ERROR, 11);
        assert_eq!(status_to_win32(status), ERROR_INVALID_HANDLE);

        let fs_inst = fs::global_fs();
        fs_inst.clear();
        let missing = create_file(
            "missing_win_compat.txt",
            DesiredAccess::Read,
            CreationDisposition::OpenExisting,
        );
        assert!(missing.is_err());
        assert_eq!(get_last_error(), ERROR_FILE_NOT_FOUND);
    }
}
