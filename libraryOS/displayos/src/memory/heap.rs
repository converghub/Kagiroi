// Native aarch64 grows private pages on demand. Other targets keep their
// existing fixed backing until their equivalent mapping contract is verified.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
// Several whole-display pixel buffers live here at once, and the display is
// as large as the boot information says (32 MiB each at 3840x2160). Take
// DisplayOS's own heap window: the limit is address space, and only pages
// that are used are mapped.
pub type SysHeapAllocator = kagiroi_rt::service_heap::NativeServiceHeap<
    { kagiroi_rt::service_heap::DISPLAY_SERVICE_HEAP_BYTES },
    { kagiroi_rt::service_heap::DISPLAY_SERVICE_HEAP_BASE },
>;

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
pub use fixed::SysHeapAllocator;

#[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
mod fixed {
    use crate::util::sync::Mutex;
    use core::alloc::{GlobalAlloc, Layout};
    use core::ptr::{NonNull, addr_of_mut};
    use linked_list_allocator::Heap;

    const HEAP_SIZE: usize = 32 * 1024 * 1024;
    #[repr(align(4096))]
    struct AlignedHeap([u8; HEAP_SIZE]);
    static mut HEAP: AlignedHeap = AlignedHeap([0; HEAP_SIZE]);

    pub struct SysHeapAllocator {
        heap: Mutex<(Heap, bool)>,
    }
    impl SysHeapAllocator {
        pub const fn new() -> Self {
            Self {
                heap: Mutex::new((Heap::empty(), false)),
            }
        }
    }
    unsafe impl GlobalAlloc for SysHeapAllocator {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let mut state = self.heap.lock();
            if !state.1 {
                unsafe {
                    state.0.init(addr_of_mut!(HEAP.0).cast::<u8>(), HEAP_SIZE);
                }
                state.1 = true;
            }
            state
                .0
                .allocate_first_fit(layout)
                .map(NonNull::as_ptr)
                .unwrap_or(core::ptr::null_mut())
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            if let Some(ptr) = NonNull::new(ptr) {
                unsafe {
                    self.heap.lock().0.deallocate(ptr, layout);
                }
            }
        }
    }
}
