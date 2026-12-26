extern crate alloc;

use alloc::sync::Arc;
use core::mem::size_of;
use core::sync::atomic::{Ordering, fence};
#[cfg(test)]
use std::cell::Cell;

use abi::ipc::{IPC_RING_MAGIC, IPC_RING_VERSION_V1, IpcRingHeaderV1};

use crate::cap::Capability;
use crate::eventtx;
use crate::task::WaitSet;
use crate::{Error, Result};
use kagiroi_rt::ipc::{DoorbellDecision, DoorbellGovernor, DoorbellGovernorConfig};

pub const IPC_RING_CAPACITY: usize = 128 * 1024;
pub const IPC_RING_DOORBELL_RATE: u32 = 1;
pub const IPC_RING_DOORBELL_BURST: u32 = 8;

#[repr(C)]
struct RingStorage {
    header: IpcRingHeaderV1,
    data: [u8; IPC_RING_CAPACITY],
}

impl RingStorage {
    fn new() -> Self {
        let mut header = IpcRingHeaderV1::default();
        header.init(IPC_RING_CAPACITY as u32);
        Self {
            header,
            data: [0u8; IPC_RING_CAPACITY],
        }
    }
}

#[derive(Clone)]
pub struct ShmRing {
    storage: Arc<RingStorage>,
    doorbell: Arc<spin::Mutex<Option<Capability>>>,
}

impl ShmRing {
    pub fn new() -> Self {
        let mut storage = Arc::new(RingStorage::new());
        let header_ptr = {
            let inner = Arc::get_mut(&mut storage).expect("ipc ring init");
            &mut inner.header as *mut IpcRingHeaderV1
        };
        let mut doorbell = Capability::default();
        let mut doorbell_opt = None;
        if eventtx::event_create(
            &mut doorbell,
            IPC_RING_DOORBELL_RATE,
            IPC_RING_DOORBELL_BURST,
            0,
        )
        .is_ok()
        {
            publish_doorbell(header_ptr, &doorbell);
            doorbell_opt = Some(doorbell);
        }
        #[cfg(any(
            test,
            all(
                not(target_os = "none"),
                not(all(target_arch = "wasm32", target_os = "unknown"))
            )
        ))]
        if doorbell_opt.is_none() {
            // Host-side tests do not have guest eventtx backing, so keep local IPC semantics
            // deterministic without weakening the guest (`target_os = "none"`) contract.
            let cap = Capability {
                res_id: 1,
                rights: 1,
                mac: 1,
            };
            publish_doorbell(header_ptr, &cap);
            doorbell_opt = Some(cap);
        }
        fence(Ordering::Release);
        Self {
            storage,
            doorbell: Arc::new(spin::Mutex::new(doorbell_opt)),
        }
    }

    pub fn governor() -> DoorbellGovernor {
        DoorbellGovernor::new(DoorbellGovernorConfig::conservative())
    }

    fn header(&self) -> &IpcRingHeaderV1 {
        &self.storage.header
    }

    fn data_ptr(&self) -> *mut u8 {
        self.storage.data.as_ptr() as *mut u8
    }

    pub fn capacity(&self) -> u32 {
        let cap = self.header().capacity;
        if cap == 0 {
            IPC_RING_CAPACITY as u32
        } else {
            cap
        }
    }

    pub fn fill_len(&self) -> u32 {
        if !self.operational_header_valid() {
            return 0;
        }
        let cap = self.capacity().max(1);
        let head = self.header().head.load(Ordering::Acquire) % cap;
        let tail = self.header().tail.load(Ordering::Acquire) % cap;
        if tail >= head {
            tail - head
        } else {
            cap - (head - tail)
        }
    }

    pub fn is_read_closed(&self) -> bool {
        self.header().closed_read.load(Ordering::Acquire) != 0
    }

    pub fn is_write_closed(&self) -> bool {
        self.header().closed_write.load(Ordering::Acquire) != 0
    }

    pub fn close_read(&self) {
        self.header().closed_read.store(1, Ordering::Release);
    }

    pub fn close_write(&self) {
        self.header().closed_write.store(1, Ordering::Release);
    }

    pub fn read(&self, out: &mut [u8]) -> Result<usize> {
        self.ensure_operational_header()?;
        if out.is_empty() {
            return Ok(0);
        }
        let cap = self.capacity().max(2);
        let head = self.header().head.load(Ordering::Acquire) % cap;
        let tail = self.header().tail.load(Ordering::Acquire) % cap;
        if head == tail {
            return Ok(0);
        }
        let fill = if tail >= head {
            tail - head
        } else {
            cap - (head - tail)
        };
        let to_read = core::cmp::min(out.len(), fill as usize);
        let first = core::cmp::min(to_read, (cap - head) as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(
                self.data_ptr().add(head as usize),
                out.as_mut_ptr(),
                first,
            );
        }
        if to_read > first {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    self.data_ptr(),
                    out.as_mut_ptr().add(first),
                    to_read - first,
                );
            }
        }
        let new_head = (head + to_read as u32) % cap;
        self.header().head.store(new_head, Ordering::Release);
        Ok(to_read)
    }

    pub fn write(&self, buf: &[u8], governor: &mut DoorbellGovernor) -> Result<usize> {
        self.write_selected(buf, governor, false)
    }

    pub(super) fn write_whole(&self, buf: &[u8], governor: &mut DoorbellGovernor) -> Result<usize> {
        self.write_selected(buf, governor, true)
    }

    fn write_selected(
        &self,
        buf: &[u8],
        governor: &mut DoorbellGovernor,
        indivisible: bool,
    ) -> Result<usize> {
        self.ensure_operational_header()?;
        if buf.is_empty() {
            return Ok(0);
        }
        if self.is_write_closed() {
            return Err(Error::InvalidArgument);
        }
        let doorbell = self.require_doorbell()?;
        let cap = self.capacity().max(2);
        let head = self.header().head.load(Ordering::Acquire) % cap;
        let tail = self.header().tail.load(Ordering::Acquire) % cap;
        let fill_before = if tail >= head {
            tail - head
        } else {
            cap - (head - tail)
        };
        let free = cap.saturating_sub(1 + fill_before);
        let Some(src) = abi::fifo_bytes::write_prefix(buf, free as usize, indivisible) else {
            return Ok(0);
        };
        let to_write = src.len();
        let first = core::cmp::min(to_write, (cap - tail) as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(src.as_ptr(), self.data_ptr().add(tail as usize), first);
        }
        if to_write > first {
            unsafe {
                core::ptr::copy_nonoverlapping(
                    src.as_ptr().add(first),
                    self.data_ptr(),
                    to_write - first,
                );
            }
        }
        let new_tail = (tail + to_write as u32) % cap;
        self.header().tail.store(new_tail, Ordering::Release);
        let fill_after = fill_before.saturating_add(to_write as u32).min(cap);
        self.maybe_signal(governor, fill_before, fill_after, cap, doorbell)?;
        Ok(to_write)
    }

    pub fn wait_hint_read(&self) -> Result<WaitSet> {
        self.ensure_operational_header()?;
        if self.fill_len() != 0 {
            Ok(WaitSet::NONE)
        } else {
            Ok(WaitSet::IPC_STOR)
        }
    }

    pub fn readable(&self) -> bool {
        if !self.operational_header_valid() {
            return false;
        }
        self.fill_len() != 0
    }

    pub fn writable(&self) -> bool {
        if !self.operational_header_valid() {
            return false;
        }
        let cap = self.capacity().max(2);
        let head = self.header().head.load(Ordering::Acquire) % cap;
        let tail = self.header().tail.load(Ordering::Acquire) % cap;
        let fill = if tail >= head {
            tail - head
        } else {
            cap - (head - tail)
        };
        fill < cap.saturating_sub(1)
    }

    fn maybe_signal(
        &self,
        governor: &mut DoorbellGovernor,
        fill_before: u32,
        fill_after: u32,
        capacity: u32,
        doorbell: Capability,
    ) -> Result<()> {
        let decision = governor.on_write(fill_before, fill_after, capacity);
        if let DoorbellDecision::Signal { .. } = decision {
            match signal_doorbell(&doorbell) {
                Ok(()) => governor.on_signal_result(true),
                Err(err) => {
                    governor.on_signal_result(false);
                    self.poison_on_signal_failure();
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn load_doorbell(&self) -> Option<Capability> {
        if !self.operational_header_valid() {
            return None;
        }
        {
            let guard = self.doorbell.lock();
            if guard.is_some() {
                return *guard;
            }
        }
        let hdr = self.header();
        if hdr.doorbell_ready.load(Ordering::Acquire) == 0 {
            return None;
        }
        let packed = unsafe { core::ptr::read_volatile(&hdr.doorbell_packed) };
        let mac = unsafe { core::ptr::read_volatile(&hdr.doorbell_mac) };
        let res_id = (packed & 0xFFFF_FFFF) as u32;
        let rights = (packed >> 32) as u32;
        if res_id == 0 || rights == 0 || mac == 0 {
            return None;
        }
        let cap = Capability {
            res_id,
            rights,
            mac,
        };
        *self.doorbell.lock() = Some(cap);
        Some(cap)
    }

    fn require_doorbell(&self) -> Result<Capability> {
        self.load_doorbell().ok_or(Error::IOError)
    }

    fn operational_header_valid(&self) -> bool {
        header_valid(self.header())
    }

    fn ensure_operational_header(&self) -> Result<()> {
        if self.operational_header_valid() {
            Ok(())
        } else {
            Err(Error::IOError)
        }
    }

    pub fn readiness_error(&self) -> Result<()> {
        self.ensure_operational_header()
    }

    #[doc(hidden)]
    pub fn poison_for_test_only(&self) {
        self.poison_on_signal_failure();
    }

    fn poison_on_signal_failure(&self) {
        let hdr = self.header() as *const IpcRingHeaderV1 as *mut IpcRingHeaderV1;
        unsafe {
            (*hdr).magic = 0;
            (*hdr).version = 0;
            (*hdr).doorbell_ready.store(0, Ordering::Release);
        }
        *self.doorbell.lock() = None;
        fence(Ordering::Release);
    }
}

impl Default for ShmRing {
    fn default() -> Self {
        Self::new()
    }
}

fn publish_doorbell(header_ptr: *mut IpcRingHeaderV1, cap: &Capability) {
    if header_ptr.is_null() {
        return;
    }
    let hdr = unsafe { &mut *header_ptr };
    let packed = ((cap.rights as u64) << 32) | (cap.res_id as u64);
    unsafe {
        core::ptr::write_volatile(&mut hdr.doorbell_packed, packed);
        core::ptr::write_volatile(&mut hdr.doorbell_mac, cap.mac);
    }
    hdr.doorbell_ready.store(1, Ordering::Release);
}

fn signal_doorbell(cap: &Capability) -> Result<()> {
    #[cfg(any(
        test,
        all(
            not(target_os = "none"),
            not(all(target_arch = "wasm32", target_os = "unknown"))
        )
    ))]
    {
        // Host-side tests exercise shared-memory semantics only; guest signaling remains fail-closed.
        let _ = cap;
        #[cfg(test)]
        {
            if TEST_SIGNAL_DOORBELL_FAIL.with(|cell| {
                let fail = cell.get();
                if fail {
                    cell.set(false);
                }
                fail
            }) {
                return Err(Error::IOError);
            }
        }
        Ok(())
    }
    #[cfg(all(
        not(test),
        any(target_os = "none", all(target_arch = "wasm32", target_os = "unknown"))
    ))]
    {
        eventtx::event_signal(cap)
    }
}

pub fn header_valid(header: &IpcRingHeaderV1) -> bool {
    header.magic == IPC_RING_MAGIC
        && header.version == IPC_RING_VERSION_V1
        && header.capacity > 1
        && header.capacity <= IPC_RING_CAPACITY as u32
}

#[cfg(test)]
std::thread_local! {
    // Signal failure injection must stay thread-local so parallel host-side
    // tests cannot accidentally consume another test's one-shot failure.
    static TEST_SIGNAL_DOORBELL_FAIL: Cell<bool> = const { Cell::new(false) };
}

pub fn header_bytes() -> usize {
    size_of::<IpcRingHeaderV1>()
}
