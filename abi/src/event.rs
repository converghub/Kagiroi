pub const EVENT_TYPE_IRQ: u32 = 0;
pub const EVENT_TYPE_ABORT: u32 = 1;
pub const EVENT_TYPE_PGF: u32 = 2;
pub const EVENT_TYPE_ABORT_OVERFLOW: u32 = 3;
pub const EVENT_TYPE_RECLAIM: u32 = 4;

// IRQ lines of interest (data32 meaning depends on event type)
pub const IRQ_KEYBOARD: u32 = 1;
pub const IRQ_MOUSE: u32 = 12; // PS/2 mouse (AUX), PIC IRQ12

pub const IRQ_AFFINITY_VERSION_V1: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IrqAffinityV1 {
    pub version: u32,
    pub mask: u64,
    pub reserved: u64,
}
