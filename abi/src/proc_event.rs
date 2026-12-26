#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcEventKindV1 {
    Exit = 1,
    Signal = 2,
    Abort = 3,
    Fork = 4,
    Exec = 5,
    Clone = 6,
    Job = 7,
    SignalDeliver = 8,
}

pub const PROC_EVENT_RECORD_VERSION_V1: u16 = 1;
pub const PROC_EVENT_FLAG_ACK_REQUIRED: u32 = 1 << 0;
pub const PROC_EVENT_FLAG_FROM_KERNEL: u32 = 1 << 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct ProcEventRecordV1 {
    pub version: u16,
    pub kind: u16, // ProcEventKindV1
    pub pid: u32,  // subject/target pid
    pub seq: u32,
    pub code: i32, // exit status or signal number
    pub flags: u32,
    pub aux: u64, // sender pid or implementation-defined detail
}

impl ProcEventRecordV1 {
    pub const fn new(kind: ProcEventKindV1, pid: u32, seq: u32, code: i32) -> Self {
        Self {
            version: PROC_EVENT_RECORD_VERSION_V1,
            kind: kind as u16,
            pid,
            seq,
            code,
            flags: 0,
            aux: 0,
        }
    }
}
