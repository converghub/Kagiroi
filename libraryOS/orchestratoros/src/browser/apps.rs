//! The supervisor's side of launching an app: what its contract grants, and
//! the request its parent waits on. The host only carries bytes and creates
//! the worker; the kernel issues and checks the rights.
use abi::proc_ipc::ProcIpcSharedV1;
use orchestratoros::app_launch::app_launch_grants;
use orchestratoros::proc_ipc_receiver::{ProcIpcReceiverV1, ProcIpcRecheckV1};
use std::cell::RefCell;

const MAX_NAME_BYTES: usize = 64;
const PAGE_BYTES: usize = size_of::<ProcIpcSharedV1>();
/// The contract grants a capability to notify the launching parent.
const GRANT_NOTIFY_PARENT: u32 = 1;
/// The contract grants the network service.
const GRANT_NETWORK: u32 = 2;
/// This policy holds no contract for the name.
const NO_CONTRACT: u32 = u32::MAX;

thread_local! {
    static NAME: RefCell<[u8; MAX_NAME_BYTES]> = const { RefCell::new([0; MAX_NAME_BYTES]) };
    static PAGE: RefCell<[u8; PAGE_BYTES]> = const { RefCell::new([0; PAGE_BYTES]) };
    static RECEIVER: RefCell<ProcIpcReceiverV1> = const { RefCell::new(ProcIpcReceiverV1::new()) };
}

#[unsafe(no_mangle)]
pub extern "C" fn app_name_input() -> *mut u8 {
    NAME.with_borrow_mut(|bytes| bytes.as_mut_ptr())
}

/// The name the host wrote to the name buffer.
pub(super) fn read_name(length: usize) -> Option<String> {
    NAME.with_borrow(|bytes| {
        bytes
            .get(..length)
            .filter(|name| !name.is_empty())
            .and_then(|name| std::str::from_utf8(name).ok())
            .map(str::to_owned)
    })
}

/// Writes a name for the host to read; returns its length.
pub(super) fn write_name(name: &str) -> usize {
    NAME.with_borrow_mut(|bytes| {
        let Some(target) = bytes.get_mut(..name.len()) else {
            return 0;
        };
        target.copy_from_slice(name.as_bytes());
        name.len()
    })
}

/// The grants of the launch contract for the name written to
/// `app_name_input`, as bits; `u32::MAX` when there is no contract.
#[unsafe(no_mangle)]
pub extern "C" fn app_launch(length: usize) -> u32 {
    if !super::SYSTEM.with_borrow(Option::is_some) {
        return NO_CONTRACT;
    }
    NAME.with_borrow(|bytes| {
        bytes
            .get(..length)
            .and_then(|name| std::str::from_utf8(name).ok())
            .and_then(app_launch_grants)
            .map_or(NO_CONTRACT, |grants| {
                (if grants.notify_parent {
                    GRANT_NOTIFY_PARENT
                } else {
                    0
                }) | (if grants.network { GRANT_NETWORK } else { 0 })
            })
    })
}

/// Registers the request `sender` is to answer, before it runs. Returns the
/// request's token; zero when it cannot be registered.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_expect(sender: u32, trace: u64, nonce: u32) -> u64 {
    if !abi::proc::is_dynamic_pid_v1(sender) || !super::SYSTEM.with_borrow(Option::is_some) {
        return 0;
    }
    RECEIVER.with_borrow_mut(|receiver| receiver.expect(sender, trace, nonce).unwrap_or(0))
}

#[unsafe(no_mangle)]
pub extern "C" fn ipc_page_input() -> *mut u8 {
    PAGE.with_borrow_mut(|bytes| bytes.as_mut_ptr())
}

#[unsafe(no_mangle)]
pub extern "C" fn ipc_page_size() -> usize {
    PAGE_BYTES
}

/// A notification from `sender` arrived and its page was copied to
/// `ipc_page_input`: look again. True when its reply was adopted by this look.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_recheck(sender: u32) -> bool {
    let page = PAGE.with_borrow(|bytes| {
        // The copy holds every byte of the page, at no particular alignment.
        unsafe { core::ptr::read_unaligned(bytes.as_ptr().cast::<ProcIpcSharedV1>()) }
    });
    RECEIVER
        .with_borrow_mut(|receiver| receiver.recheck(sender, &page) == ProcIpcRecheckV1::Adopted)
}

/// How many replies the receiver has adopted from `sender`: none or one.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_adopted(sender: u32) -> u32 {
    RECEIVER.with_borrow(|receiver| u32::from(receiver.adopted(sender).is_some()))
}

/// Copies the adopted reply of `sender` to `ipc_page_input` and returns its
/// length; `usize::MAX` when none was adopted.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_adopted_reply(sender: u32) -> usize {
    RECEIVER.with_borrow(|receiver| {
        let Some(adopted) = receiver.adopted(sender) else {
            return usize::MAX;
        };
        let reply = adopted.reply();
        PAGE.with_borrow_mut(|bytes| bytes[..reply.len()].copy_from_slice(reply));
        reply.len()
    })
}

/// `sender` has ended: its request and what was adopted from it are dropped.
#[unsafe(no_mangle)]
pub extern "C" fn ipc_forget(sender: u32) -> bool {
    RECEIVER.with_borrow_mut(|receiver| receiver.forget(sender))
}
