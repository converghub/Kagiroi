use core::sync::atomic::{AtomicU32, Ordering};

pub const IPC_RING_MAGIC: u32 = 0x4950_4352; // "IPCR"
pub const IPC_RING_VERSION_V1: u32 = 1;

#[repr(C)]
#[derive(Debug)]
pub struct IpcRingHeaderV1 {
    pub magic: u32,
    pub version: u32,
    pub capacity: u32,
    pub flags: u32,
    pub head: AtomicU32,
    pub tail: AtomicU32,
    pub doorbell_ready: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
    pub closed_read: AtomicU32,
    pub closed_write: AtomicU32,
}

impl Default for IpcRingHeaderV1 {
    fn default() -> Self {
        Self {
            magic: IPC_RING_MAGIC,
            version: IPC_RING_VERSION_V1,
            capacity: 0,
            flags: 0,
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            doorbell_ready: AtomicU32::new(0),
            doorbell_packed: 0,
            doorbell_mac: 0,
            closed_read: AtomicU32::new(0),
            closed_write: AtomicU32::new(0),
        }
    }
}

impl IpcRingHeaderV1 {
    pub fn init(&mut self, capacity: u32) {
        self.magic = IPC_RING_MAGIC;
        self.version = IPC_RING_VERSION_V1;
        self.capacity = capacity;
        self.flags = 0;
        self.head.store(0, Ordering::Release);
        self.tail.store(0, Ordering::Release);
        self.doorbell_ready.store(0, Ordering::Release);
        self.doorbell_packed = 0;
        self.doorbell_mac = 0;
        self.closed_read.store(0, Ordering::Release);
        self.closed_write.store(0, Ordering::Release);
    }
}
