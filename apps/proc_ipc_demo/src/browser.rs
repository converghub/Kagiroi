//! Browser loader access to the process IPC page in this instance's linear memory.
use libos_common::proc_ipc::{self, ProcIpcSharedV1};

#[unsafe(no_mangle)]
pub extern "C" fn ipc_request(id: u32, rights: u32, mac: u64, trace: u64, nonce: u32) -> u64 {
    let page = unsafe { &mut *proc_ipc::shared_ptr() };
    *page = ProcIpcSharedV1 {
        magic: proc_ipc::PROC_IPC_MAGIC,
        version: proc_ipc::PROC_IPC_VERSION_V1,
        doorbell_res_id: id,
        doorbell_rights: rights,
        doorbell_mac: mac,
        ..Default::default()
    };
    unsafe { proc_ipc::write_trace_meta(page, trace, nonce) }.request_token
}

/// The process IPC page. The loader copies it to the receiver when the kernel
/// has recorded this process's notification; whether it holds the reply to
/// the registered request is the receiver's to judge.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_page() -> *const u8 {
    unsafe { proc_ipc::shared_ptr() }.cast()
}
#[unsafe(no_mangle)]
pub extern "C" fn ipc_page_size() -> usize {
    size_of::<ProcIpcSharedV1>()
}
