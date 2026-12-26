use orchestratoros::{handle_alloc_error, handle_panic};

#[alloc_error_handler]
fn alloc_error_handler(layout: core::alloc::Layout) -> ! {
    handle_alloc_error(layout)
}

#[panic_handler]
fn panic_handler(info: &core::panic::PanicInfo) -> ! {
    handle_panic(info)
}

#[unsafe(no_mangle)]
pub extern "C" fn _start() -> ! {
    let _ = kagiroi_rt::io::write(1, b"[ORCH][BOOT][CHK] _start\n");
    super::enter_orchestrator()
}
