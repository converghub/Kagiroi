//! Two freestanding read-width functions. The broker builds this fixture
//! separately from the service. Neither function takes a pointer, has state,
//! calls another function, or performs I/O. Each returns its *own* observed
//! instruction address (above the low byte) together with the scalar result.
#![cfg_attr(target_os = "none", no_std)]
#![cfg_attr(target_os = "none", no_main)]

#[cfg(not(target_os = "none"))]
fn main() {}

#[cfg(target_os = "none")]
#[panic_handler]
fn panic(_: &core::panic::PanicInfo<'_>) -> ! {
    loop {
        core::hint::spin_loop();
    }
}

#[cfg(all(target_os = "none", target_arch = "aarch64"))]
#[inline(always)]
fn at(width: u32) -> u64 {
    let current: u64;
    // SAFETY: reads the current PC, with no memory or stack access.
    unsafe {
        core::arch::asm!("adr {}, .", out(reg) current, options(nostack,nomem,preserves_flags))
    };
    (current << 8) | u64::from(width)
}

#[cfg(all(target_os = "none", target_arch = "aarch64"))]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".reader.lead")]
pub extern "C" fn reader_lead(offset: u32, _remaining: u32) -> u64 {
    at(if offset == 0 { 2 } else { 1 })
}

#[cfg(all(target_os = "none", target_arch = "aarch64"))]
#[unsafe(no_mangle)]
#[unsafe(link_section = ".reader.rest")]
pub extern "C" fn reader_rest(_offset: u32, remaining: u32) -> u64 {
    at(remaining)
}
