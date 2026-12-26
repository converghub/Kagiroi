//! Minimal signal ABI v1 (Kagiroi-native).

pub const SIGNAL_ACTION_VERSION_V1: u16 = 1;

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignalV1 {
    None = 0,
    Hup = 1,
    Int = 2,
    Quit = 3,
    Ill = 4,
    Trap = 5,
    Abort = 6,
    Bus = 7,
    Fpe = 8,
    Kill = 9,
    Usr1 = 10,
    Segv = 11,
    Usr2 = 12,
    Pipe = 13,
    Alrm = 14,
    Term = 15,
    Child = 17,
    Cont = 18,
    Stop = 19,
    Tstp = 20,
    Ttin = 21,
    Ttou = 22,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignalSetV1 {
    pub mask: u64,
}

impl SignalSetV1 {
    pub const fn empty() -> Self {
        Self { mask: 0 }
    }

    pub fn contains(&self, sig: SignalV1) -> bool {
        let bit = sig as u8;
        if bit == 0 || bit > 63 {
            return false;
        }
        (self.mask & (1u64 << (bit - 1))) != 0
    }

    pub fn insert(&mut self, sig: SignalV1) {
        let bit = sig as u8;
        if bit == 0 || bit > 63 {
            return;
        }
        self.mask |= 1u64 << (bit - 1);
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SignalActionV1 {
    pub version: u16,
    pub flags: u16,
    pub handler: u64,
    pub mask: SignalSetV1,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SigInfoV1 {
    pub signo: u16,
    pub code: u16,
    pub sender_pid: u32,
    pub payload: u64,
}
