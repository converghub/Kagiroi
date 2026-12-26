pub const PROC_IPC_MAGIC: u32 = 0x5049_5043; // "PIPC"
pub const PROC_IPC_VERSION_V1: u32 = 1;
pub const PROC_IPC_RESP_XOR: u64 = 0xA5A5_5A5A_A5A5_5A5A;
pub const PROC_IPC_PAYLOAD_MAX: usize = 64;
pub const PROC_IPC_REPLY_MAX: usize = 64;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ProcIpcSharedV1 {
    pub magic: u32,
    pub version: u32,
    pub doorbell_res_id: u32,
    pub doorbell_rights: u32,
    pub doorbell_mac: u64,
    pub request: u64,
    pub response: u64,
    pub status: u32,
    pub payload_len: u32,
    pub reply_len: u32,
    pub reserved0: u32,
    pub payload: [u8; PROC_IPC_PAYLOAD_MAX],
    pub reply: [u8; PROC_IPC_REPLY_MAX],
}

impl Default for ProcIpcSharedV1 {
    fn default() -> Self {
        Self {
            magic: 0,
            version: 0,
            doorbell_res_id: 0,
            doorbell_rights: 0,
            doorbell_mac: 0,
            request: 0,
            response: 0,
            status: 0,
            payload_len: 0,
            reply_len: 0,
            reserved0: 0,
            payload: [0; PROC_IPC_PAYLOAD_MAX],
            reply: [0; PROC_IPC_REPLY_MAX],
        }
    }
}
