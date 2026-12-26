//! Pointer-free LinuxCompat workspace requests from an admitted browser
//! process. The native mount owns the object quota, open descriptions, offsets,
//! directory mutations and read/write permissions.
use crate::private_workspace::mount::WorkspaceMount;
use abi::linux_workspace::{
    IO_CHUNK, PATH_MAX, VERSION, WorkspaceIdentity, WorkspaceRequestHeader,
};
use std::cell::RefCell;

pub(super) const SHELL_PID: u32 =
    (1 << abi::proc::PID_INDEX_BITS_V1) | abi::proc::PID_RESERVED_SERVICE_BOUND_V1 as u32;
struct Session {
    identity: WorkspaceIdentity,
    mount: WorkspaceMount,
    sequence: u64,
}
thread_local! {
    static MOUNT: RefCell<Option<Session>> = const { RefCell::new(None) };
    static IN: RefCell<[u8;PATH_MAX*2+IO_CHUNK]> = const { RefCell::new([0;PATH_MAX*2+IO_CHUNK]) };
    static OUT: RefCell<[u8;IO_CHUNK]> = const { RefCell::new([0;IO_CHUNK]) };
}
#[unsafe(no_mangle)]
pub extern "C" fn shell_pid() -> u32 {
    SHELL_PID
}
pub(super) fn start(generation: u64) -> bool {
    let identity = WorkspaceIdentity {
        root_pid: SHELL_PID,
        fs_namespace: 1,
        generation,
    };
    let Ok(mount) = WorkspaceMount::new(identity, 1024, 8 * 1024 * 1024, 512) else {
        return false;
    };
    MOUNT.set(Some(Session {
        identity,
        mount,
        sequence: 0,
    }));
    true
}
pub(super) fn finish() {
    MOUNT.set(None);
}
#[unsafe(no_mangle)]
pub extern "C" fn workspace_input() -> *mut u8 {
    IN.with_borrow_mut(|v| v.as_mut_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn workspace_output() -> *const u8 {
    OUT.with_borrow(|v| v.as_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn workspace_request(
    pid: u32,
    op: u16,
    token: u64,
    offset: u64,
    flags: u32,
    first: u32,
    second: u32,
    input: u32,
    limit: u32,
) -> i64 {
    if !super::can_read(&super::GRANTS.lock().unwrap(), pid) {
        return -13;
    }
    if first as usize > PATH_MAX
        || second as usize > PATH_MAX
        || input as usize > IO_CHUNK
        || limit as usize > IO_CHUNK
    {
        return -22;
    }
    MOUNT.with_borrow_mut(|slot| {
        let Some(session) = slot.as_mut() else {
            return -9;
        };
        let Some(sequence) = session.sequence.checked_add(1) else {
            return -75;
        };
        session.sequence = sequence;
        let header = WorkspaceRequestHeader {
            version: VERSION,
            operation: op,
            subject_pid: pid,
            workspace: session.identity,
            request_id: sequence,
            handle: token,
            offset,
            flags,
            first_len: first as u16,
            second_len: second as u16,
            input_len: input,
            output_limit: limit,
            directory: 0,
            other_directory: 0,
        };
        IN.with_borrow(|bytes| {
            let Some(request) = header.parse(&bytes[..(first + second + input) as usize]) else {
                return -22;
            };
            OUT.with_borrow_mut(|out| {
                session
                    .mount
                    .dispatch(request, &mut out[..limit as usize])
                    .unwrap_or_else(|e| e as i64)
            })
        })
    })
}
