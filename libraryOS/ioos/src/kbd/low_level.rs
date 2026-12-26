//! EXO_ABI の最小限 FFI ラッパ。
//! unsafeな境界をここに集中させる。

use crate::cap::{self, Capability};
use libos_common::cap::Rights;
pub use libos_common::event::ExoEvent;
use libos_common::resid::ResId;

/// IRQ1 = キーボード
pub const RES_IRQ1: u32 = ((0x1_u32) << 28) | 1;
pub const EVENT_TYPE_IRQ: u32 = 0;

/// IRQ1 authority is retained for the IOOS process lifetime. Fresh acquisition
/// therefore requests explicit rollback authority at the policy boundary.
pub fn claim_irq1_for_process_lifetime() -> Option<Capability> {
    cap::claim_for_process_lifetime(ResId(RES_IRQ1), Rights::X | Rights::S).ok()
}

/// IRQをリングバッフに結合
pub fn exo_bind_irq(cap: &Capability, ring_ptr: *mut ExoEvent, ring_len: u32) -> bool {
    cap::bind_irq(cap, ring_ptr as *const u8, ring_len).is_ok()
}
