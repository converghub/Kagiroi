#[repr(C)]
#[derive(Clone, Copy)]
pub struct ExoEvent {
    pub type_: u32,
    pub data32: u32,
    pub data64: u64,
}

use core::sync::atomic::{AtomicU32, Ordering};

#[repr(C)]
pub struct EventRing {
    pub ptr: *mut ExoEvent,
    pub len: u32,
    pub write: AtomicU32,
    pub read: AtomicU32,
}

unsafe impl Send for EventRing {}
unsafe impl Sync for EventRing {}

impl EventRing {
    pub const fn new(ptr: *mut ExoEvent, len: u32) -> Self {
        Self {
            ptr,
            len,
            write: AtomicU32::new(0),
            read: AtomicU32::new(0),
        }
    }

    pub fn pop(&self) -> Option<ExoEvent> {
        // Safety guard: if ring buffer pointer is null, avoid page fault
        if self.ptr.is_null() || self.len == 0 {
            return None;
        }

        let r = self.read.load(Ordering::Relaxed);
        let w = self.write.load(Ordering::Acquire);
        if r == w {
            return None;
        }

        let ev = unsafe { core::ptr::read_volatile(self.ptr.add((r % self.len) as usize)) };
        self.read.store(r.wrapping_add(1), Ordering::Release);
        Some(ev)
    }

    pub fn as_mut_ptr(&self) -> *mut ExoEvent {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn reset(&self) {
        self.read.store(0, Ordering::Release);
        self.write.store(0, Ordering::Release);
    }
}

pub const EVENT_TYPE_IRQ: u32 = abi::event::EVENT_TYPE_IRQ;
pub const EVENT_TYPE_ABORT: u32 = abi::event::EVENT_TYPE_ABORT;
pub const EVENT_TYPE_PGF: u32 = abi::event::EVENT_TYPE_PGF;
pub const EVENT_TYPE_ABORT_OVERFLOW: u32 = abi::event::EVENT_TYPE_ABORT_OVERFLOW;
pub const EVENT_TYPE_RECLAIM: u32 = abi::event::EVENT_TYPE_RECLAIM;
pub const IRQ_KEYBOARD: u32 = abi::event::IRQ_KEYBOARD;
pub const IRQ_MOUSE: u32 = abi::event::IRQ_MOUSE;
