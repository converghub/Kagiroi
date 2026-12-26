use crate::kbd::low_level::ExoEvent;

pub const RING_LEN: usize = 128;

#[repr(C, align(8))]
pub struct EventRing {
    pub wptr: u32,
    pub rptr: u32,
    pub buf: [ExoEvent; RING_LEN],
}

impl EventRing {
    pub const fn new() -> Self {
        Self {
            wptr: 0,
            rptr: 0,
            buf: [ExoEvent {
                type_: 0,
                data32: 0,
                data64: 0,
            }; RING_LEN],
        }
    }

    pub fn pop(&mut self) -> Option<ExoEvent> {
        use core::sync::atomic::{Ordering, fence};

        let len = RING_LEN as u32;
        let r = self.rptr;
        let w = self.wptr;

        // ポインタが異常値の場合は安全側に修正
        if r >= len * 2 || w >= len * 2 {
            self.rptr = r % len;
            self.wptr = w % len;
        }

        if self.rptr == self.wptr {
            return None;
        }

        // wrap と OOB 防止
        let idx = (self.rptr % len) as usize;
        let ev = unsafe { core::ptr::read_volatile(self.buf.as_ptr().add(idx)) };

        // 書き込み側と正しく順序付け
        fence(Ordering::SeqCst);
        self.rptr = self.rptr.wrapping_add(1);
        Some(ev)
    }
}
