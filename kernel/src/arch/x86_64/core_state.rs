use crate::arch::x86_64::cpu::MAX_CORE;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CoreState {
    Booting,
    Hlt32,
    Ready64,
}

#[derive(Debug, Clone, Copy)]
#[repr(C)]
pub struct CoreEntry {
    pub state: CoreState,
}

impl CoreEntry {
    pub const fn new() -> Self {
        Self {
            state: CoreState::Booting,
        }
    }
}

#[unsafe(no_mangle)]
pub static mut CORES: [CoreEntry; MAX_CORE] = [CoreEntry::new(); MAX_CORE];
