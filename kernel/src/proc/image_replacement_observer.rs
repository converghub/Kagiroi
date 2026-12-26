//! ELF readback for archived raw exec diagnostics and active image timing.

#[cfg(any(test, target_arch = "aarch64"))]
#[path = "image_replacement_timing.rs"]
pub(crate) mod timing;

use abi::image_replacement_observer as wire;

#[repr(C, align(4096))]
pub(crate) struct RetiredObserverV1([u64; wire::BYTES / 8]);

impl RetiredObserverV1 {
    const fn empty() -> Self {
        let mut words = [0; wire::BYTES / 8];
        words[0] = wire::MAGIC;
        words[1] = wire::VERSION;
        words[2] = wire::BYTES as u64;
        words[3] = wire::HEADER_BYTES as u64;
        words[4] = wire::RECORD_BYTES as u64;
        words[5] = wire::CAPACITY as u64;
        Self(words)
    }
}

const _: () = assert!(core::mem::size_of::<RetiredObserverV1>() == wire::BYTES);

// Retain the empty data segment object for the GTK diagnostic ELF reader.
#[used]
#[unsafe(no_mangle)]
#[cfg_attr(
    target_os = "none",
    unsafe(link_section = ".data.kagiroi_image_replacement_observer")
)]
pub(crate) static mut KAGIROI_IMAGE_REPLACEMENT_OBSERVER_V1: RetiredObserverV1 =
    RetiredObserverV1::empty();
