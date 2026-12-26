//! Per-worker storage capability. Only the holder of the session's IPC port can
//! submit requests. The platform adapter commits to IndexedDB after admission.
#[path = "core/authority.rs"]
mod authority;

use abi::storage::{
    STORAGE_EFFECT_FLUSH, STORAGE_EFFECT_READ, STORAGE_EFFECT_WRITE,
    STORAGE_NAMESPACE_CLASS_ARTIFACT_STORE, StorageNamespaceDescriptorV1, StorageOpcode,
};
use std::cell::RefCell;

// Browser-specific backend kind. It owns one origin-local workspace object.
const INDEXED_DB: u16 = 0x8000;

thread_local! {
    static SESSION: RefCell<Option<(StorageNamespaceDescriptorV1, u64, u32)>> = const { RefCell::new(None) };
}

#[unsafe(no_mangle)]
pub extern "C" fn open_session(epoch: u64, writable: u32) -> u32 {
    if epoch == 0 || writable > 1 {
        return 0;
    }
    SESSION.with_borrow_mut(|slot| {
        if slot.is_some() {
            return 0;
        }
        let effects = if writable == 1 {
            STORAGE_EFFECT_READ | STORAGE_EFFECT_WRITE | STORAGE_EFFECT_FLUSH
        } else {
            STORAGE_EFFECT_READ
        };
        let mut descriptor = authority::build_descriptor(
            1,
            STORAGE_NAMESPACE_CLASS_ARTIFACT_STORE,
            INDEXED_DB,
            effects,
            b"kagiroi.browser.workspace.v1",
            b"indexeddb",
        );
        descriptor.lease_epoch = epoch;
        *slot = Some((descriptor, epoch, 0));
        1
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn admit(epoch: u64, seq: u32, opcode: u32) -> u32 {
    SESSION.with_borrow_mut(|slot| {
        let Some((descriptor, active_epoch, previous)) = slot else {
            return 0;
        };
        let Some(op) = StorageOpcode::from_raw(opcode) else {
            return 0;
        };
        if epoch != *active_epoch || previous.checked_add(1) != Some(seq) {
            return 0;
        }
        *previous = seq;
        u32::from(authority::authorize_request(descriptor, op, seq.into(), epoch).is_ok())
    })
}
