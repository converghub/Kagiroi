extern crate alloc;

#[global_allocator]
static GLOBAL_ALLOCATOR: storageos::StorageAllocator = storageos::StorageAllocator;

#[alloc_error_handler]
fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
    storageos::handle_alloc_error(layout)
}

#[panic_handler]
fn panic_handler(info: &core::panic::PanicInfo) -> ! {
    storageos::handle_panic(info)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    storageos::entry_main()
}
