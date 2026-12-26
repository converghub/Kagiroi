#[derive(Debug)]
pub enum VirtioBlkError {
    NotInitialized,
    QueueFull,
    Transport(TransportError),
    ScratchExhausted,
    DeviceError(u8),
    BufferTooSmall,
}

pub type VirtioBlkResult<T> = core::result::Result<T, VirtioBlkError>;

const VIRTIO_IRQ_RING_CAP: usize = 64;
const EMPTY_EVENT: ExoEvent = ExoEvent {
    type_: 0,
    data32: 0,
    data64: 0,
};

#[repr(C, packed)]
struct VirtqDesc {
    addr: u64,
    len: u32,
    flags: u16,
    next: u16,
}

#[repr(C, packed)]
struct VirtqUsedElem {
    id: u32,
    len: u32,
}

#[repr(C, packed)]
struct VirtioBlkReqHeader {
    typ: u32,
    reserved: u32,
    sector: u64,
}

#[used]
static mut VIRTIO_IRQ_RING_BUF: [ExoEvent; VIRTIO_IRQ_RING_CAP] =
    [EMPTY_EVENT; VIRTIO_IRQ_RING_CAP];

#[repr(C, align(4096))]
struct AlignedEventRing {
    ring: EventRing,
}

impl AlignedEventRing {
    const fn new(ptr: *mut ExoEvent, len: u32) -> Self {
        Self {
            ring: EventRing::new(ptr, len),
        }
    }
}

lazy_static! {
    static ref VIRTIO_STATE: Mutex<Option<VirtioRuntime>> = Mutex::new(None);
    static ref VIRTIO_INIT_QUARANTINE: Mutex<Option<VirtioBlockInitAttemptV1>> = Mutex::new(None);
    static ref VIRTIO_MMIO_DISCOVERY_QUARANTINE: Mutex<Option<VirtioQueueMappingV1>> =
        Mutex::new(None);
    static ref IRQ_CAP: Mutex<Option<Capability>> = Mutex::new(None);
    static ref VIRTIO_IRQ_RING: AlignedEventRing = unsafe {
        AlignedEventRing::new(VIRTIO_IRQ_RING_BUF.as_mut_ptr(), VIRTIO_IRQ_RING_CAP as u32)
    };
}

static IRQ_BOUND: AtomicBool = AtomicBool::new(false);
static DEVICE_INIT: AtomicBool = AtomicBool::new(false);
static DEVICE_INIT_IN_PROGRESS: AtomicBool = AtomicBool::new(false);
static VIRTIO_IRQ_LINE: AtomicU32 = AtomicU32::new(INVALID_IRQ_LINE);
static VIRTIO_POLL_PENDING: AtomicBool = AtomicBool::new(false);

struct QueueResources {
    base_pfn: u32,
    queue_len: u16,
    desc_uva: usize,
    avail_uva: usize,
    used_uva: usize,
    desc_phys: u64,
    avail_phys: u64,
    used_phys: u64,
    dma_cap: Option<Capability>,
    _dma_manager: DmaManager,
    _dma_region_id: u32,
    _mapped_uva: usize,
    _mapped_len: usize,
    scratch_uva: usize,
    scratch_phys: u64,
    scratch_len: usize,
}

struct VirtioRuntime {
    transport: TransportImpl,
    queue: QueueResources,
    state: QueueState,
    caps_ptr: *const Capability,
    caps_len: usize,
    current: Option<SimplePending>,
    /// completion を処理しきれなかった場合に次ループで強制 poll するフラグ
    poll_pending: bool,
}

unsafe impl Send for VirtioRuntime {}
unsafe impl Sync for VirtioRuntime {}

impl VirtioRuntime {
    fn queue_len(&self) -> u16 {
        self.queue.queue_len
    }

    fn desc_mut(&self, idx: u16) -> *mut VirtqDesc {
        debug_assert!((idx as usize) < self.queue.queue_len as usize);
        (self.queue.desc_uva as *mut VirtqDesc).wrapping_add(idx as usize)
    }

    fn caps(&self) -> &[Capability] {
        unsafe { core::slice::from_raw_parts(self.caps_ptr, self.caps_len) }
    }

    fn avail_index_ptr(&self) -> *mut u16 {
        (self.queue.avail_uva as *mut u16).wrapping_add(1)
    }

    fn avail_ring_ptr(&self) -> *mut u16 {
        (self.queue.avail_uva as *mut u16).wrapping_add(2)
    }

    fn used_index_ptr(&self) -> *mut u16 {
        (self.queue.used_uva as *mut u16).wrapping_add(1)
    }

    fn used_elem_ptr(&self, slot: usize) -> *mut VirtqUsedElem {
        let offset = 4 + slot * core::mem::size_of::<VirtqUsedElem>();
        (self.queue.used_uva + offset) as *mut VirtqUsedElem
    }

    fn descriptor_chain_alloc3(&mut self) -> Option<[u16; 3]> {
        if self.state.free.len() < 3 {
            return None;
        }
        let d0 = self.state.alloc_descriptor()?;
        let d1 = self.state.alloc_descriptor()?;
        let d2 = self.state.alloc_descriptor()?;
        Some([d0, d1, d2])
    }

    fn descriptor_chain_free(&mut self, chain: &[u16]) {
        for &idx in chain.iter() {
            self.state.free_descriptor(idx);
        }
    }

    fn push_avail(&mut self, head_index: u16) -> VirtioBlkResult<()> {
        unsafe {
            let avail_idx_ptr = self.avail_index_ptr();
            let idx = core::ptr::read_volatile(avail_idx_ptr);
            let ring_ptr = self
                .avail_ring_ptr()
                .add(idx as usize % self.queue.queue_len as usize);
            core::ptr::write_volatile(ring_ptr, head_index);
            core::ptr::write_volatile(avail_idx_ptr, idx.wrapping_add(1));
        }
        self.state.next_avail = self.state.next_avail.wrapping_add(1);
        fence(AtomicOrdering::SeqCst);
        if let Err(err) = self.transport.notify_queue(0) {
            return Err(VirtioBlkError::Transport(err));
        }
        Ok(())
    }

    fn alloc_scratch(&mut self, size: usize, align: usize) -> Option<(usize, u64)> {
        if size == 0 {
            return None;
        }
        let align_mask = if align == 0 { 0 } else { align - 1 };
        let aligned = if align_mask == 0 {
            self.state.scratch_offset
        } else {
            (self.state.scratch_offset + align_mask) & !align_mask
        };
        if aligned.checked_add(size)? > self.queue.scratch_len {
            return None;
        }
        let uva = self.queue.scratch_uva + aligned;
        let phys = self.queue.scratch_phys + aligned as u64;
        self.state.scratch_offset = aligned + size;
        Some((uva, phys))
    }

    fn pop_used(&mut self) -> Option<VirtqUsedElem> {
        unsafe {
            let used_idx_ptr = self.used_index_ptr();
            let device_idx = core::ptr::read_volatile(used_idx_ptr);
            if self.state.last_used == device_idx {
                return None;
            }
            let slot = (self.state.last_used as usize) % (self.queue.queue_len as usize);
            let elem_ptr = self.used_elem_ptr(slot);
            let elem = core::ptr::read_volatile(elem_ptr);
            self.state.last_used = self.state.last_used.wrapping_add(1);
            Some(elem)
        }
    }
}

#[allow(dead_code)]
struct QueueState {
    free: HVec<u16, MAX_QUEUE_DEPTH>,
    next_avail: u16,
    last_used: u16,
    scratch_offset: usize,
}

impl QueueState {
    fn new(queue_len: u16) -> Self {
        let mut free = HVec::new();
        let len = queue_len as usize;
        debug_assert!(len <= MAX_QUEUE_DEPTH);
        for idx in 0..len {
            free.push(idx as u16).ok();
        }
        Self {
            free,
            next_avail: 0,
            last_used: 0,
            scratch_offset: 0,
        }
    }

    fn alloc_descriptor(&mut self) -> Option<u16> {
        self.free.pop()
    }

    fn free_descriptor(&mut self, idx: u16) {
        let _ = self.free.push(idx);
    }
}

#[derive(Clone, Copy)]
struct SimplePending {
    head: u16,
    descriptors: [u16; 3],
    data_uva: usize,
    status_uva: usize,
    dst_ptr: *mut u8,
    dst_len: usize,
}
