use abi::fido_hid::REPORT_BYTES;
const FRAME_COUNT: usize = 160;
pub(crate) struct Reports {
    pub generation: u64,
    pub handle: u64,
    pub owner: u32,
    frames: [[u8; REPORT_BYTES]; FRAME_COUNT],
    head: usize,
    used: usize,
    overflow: bool,
}
impl Reports {
    pub const fn new() -> Self {
        Self {
            generation: 0,
            handle: 0,
            owner: 0,
            frames: [[0; REPORT_BYTES]; FRAME_COUNT],
            head: 0,
            used: 0,
            overflow: false,
        }
    }
    pub fn clear(&mut self) {
        self.frames.fill([0; REPORT_BYTES]);
        self.generation = 0;
        self.handle = 0;
        self.owner = 0;
        self.head = 0;
        self.used = 0;
        self.overflow = false;
    }
    pub fn receive(&mut self, generation: u64, bytes: &[u8]) {
        if self.handle == 0 || self.generation != generation || bytes.len() != REPORT_BYTES {
            return;
        }
        if self.used == FRAME_COUNT {
            self.overflow = true;
            return;
        }
        self.frames[(self.head + self.used) % FRAME_COUNT].copy_from_slice(bytes);
        self.used += 1;
    }
    pub fn readable(&self) -> bool {
        self.used != 0 || self.overflow
    }
    pub fn first(&self) -> Result<&[u8; REPORT_BYTES], isize> {
        if self.overflow {
            return Err(-75 /* EOVERFLOW */);
        }
        if self.used == 0 {
            return Err(-11 /* EAGAIN */);
        }
        Ok(&self.frames[self.head])
    }
    pub fn consume(&mut self) {
        self.frames[self.head].fill(0);
        self.head = (self.head + 1) % FRAME_COUNT;
        self.used -= 1;
    }
}

/// The writer owns one report until its exact acknowledgement or removal is
/// collected. Polling on an IRQ may record completion but cannot take it.
pub(crate) struct PendingReport {
    generation: u64,
    sequence: u64,
    result: Option<i32>,
}

impl PendingReport {
    pub const fn new(generation: u64, sequence: u64) -> Self {
        Self {
            generation,
            sequence,
            result: None,
        }
    }

    pub fn acknowledge(&mut self, generation: u64, sequence: u64, result: i32) -> Result<(), ()> {
        if self.generation != generation || self.sequence != sequence || self.result.is_some() {
            return Err(());
        }
        self.result = Some(result);
        Ok(())
    }

    pub fn remove(&mut self) {
        self.result.get_or_insert(-(abi::errno::ENODEV as i32));
    }

    pub const fn result(&self) -> Option<i32> {
        self.result
    }
}
