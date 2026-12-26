//! Event delivery for native LibOS shared-memory pipes in a dedicated worker.
use crate::{Error, Result, cap::Capability, ipc::DoorbellGovernor, shm_ring::ShmRing};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

const CHUNK: usize = 16 * 1024;
const MAX_CHANNELS: usize = 128;
#[link(wasm_import_module = "dawn")]
unsafe extern "C" {
    fn nonce() -> u64;
    fn signal(id: u32);
}
thread_local! {
    static NEXT: Cell<u32> = const { Cell::new(0) };
    static DOORBELLS: RefCell<BTreeMap<u32,u64>> = const { RefCell::new(BTreeMap::new()) };
    static CHANNELS: RefCell<BTreeMap<u32,(ShmRing,DoorbellGovernor)>> = const { RefCell::new(BTreeMap::new()) };
    static TRANSFER: RefCell<[u8; CHUNK]> = const {RefCell::new([0; CHUNK])};
}
pub(super) fn generation() -> u64 {
    unsafe { nonce() }
}
pub(super) mod eventtx {
    use super::*;
    pub fn event_create(out: &mut Capability, _rate: u32, _burst: u32, _pid: u32) -> Result<()> {
        let id = NEXT.get().checked_add(1).ok_or(Error::IOError)?;
        let mac = unsafe { nonce() };
        if mac == 0 {
            return Err(Error::IOError);
        }
        NEXT.set(id);
        DOORBELLS.with_borrow_mut(|t| t.insert(id, mac));
        *out = Capability {
            res_id: id,
            rights: 1,
            mac,
        };
        Ok(())
    }
    pub fn event_signal(cap: &Capability) -> Result<()> {
        let (id, mac) = (cap.res_id, cap.mac);
        if cap.rights != 1 || !DOORBELLS.with_borrow(|t| t.get(&id).copied() == Some(mac)) {
            return Err(Error::IOError);
        }
        unsafe { signal(cap.res_id) };
        Ok(())
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn pipe_new() -> u32 {
    CHANNELS.with_borrow_mut(|table| {
        if table.len() >= MAX_CHANNELS {
            return 0;
        }
        let before = NEXT.get();
        let ring = ShmRing::new();
        let id = NEXT.get();
        if id == before {
            return 0;
        }
        table.insert(id, (ring, ShmRing::governor()));
        id
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn pipe_close(id: u32, read: u32, write: u32) {
    CHANNELS.with_borrow_mut(|table| {
        if let Some((ring, _)) = table.get(&id) {
            if read != 0 {
                ring.close_read();
            }
            if write != 0 {
                ring.close_write();
            }
            if ring.is_read_closed() && ring.is_write_closed() {
                table.remove(&id);
                DOORBELLS.with_borrow_mut(|t| t.remove(&id));
            }
        }
    });
}
#[unsafe(no_mangle)]
pub extern "C" fn pipe_buffer() -> *mut u8 {
    TRANSFER.with_borrow_mut(|b| b.as_mut_ptr())
}
#[unsafe(no_mangle)]
pub extern "C" fn pipe_read(id: u32, len: usize) -> i32 {
    CHANNELS.with_borrow(|table| {
        let Some((ring, _)) = table.get(&id) else {
            return -9;
        };
        TRANSFER.with_borrow_mut(|b| ring.read(&mut b[..len.min(CHUNK)]).map_or(-5, |n| n as i32))
    })
}
#[unsafe(no_mangle)]
pub extern "C" fn pipe_write(id: u32, len: usize) -> i32 {
    CHANNELS.with_borrow_mut(|table| {
        let Some((ring, governor)) = table.get_mut(&id) else {
            return -9;
        };
        TRANSFER.with_borrow(|b| {
            ring.write(&b[..len.min(CHUNK)], governor)
                .map_or(-5, |n| n as i32)
        })
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pipe_ready(id: u32, writer: bool) -> i32 {
    CHANNELS.with_borrow(|table| {
        let Some((ring, _)) = table.get(&id) else {
            return -9;
        };
        if ring.readiness_error().is_err() {
            return 8;
        }
        if writer {
            i32::from(ring.writable()) * 4
        } else {
            i32::from(ring.readable())
        }
    })
}
