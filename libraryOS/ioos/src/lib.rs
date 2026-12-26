#![no_std]
#[cfg(test)]
extern crate std;
pub mod cap;
pub mod cow;
// Per-call size supported by the kernel's exact initial-image copy mechanism.
const INITIAL_IMAGE_COPY_CHUNK_BYTES: usize = 64 * 1024;

pub mod elf;
#[path = "elf/image_sha256.rs"]
pub mod image_digest;
// Physical framebuffer mapping requires a native device capability.
#[cfg(not(target_arch = "wasm32"))]
pub mod fb;
pub mod io;
pub mod irq;
pub mod kbd;
pub mod kex;
pub mod mem;
pub mod oci;
pub mod pe;
pub mod pfault;
pub mod pkg_mount;
pub mod pkg_store;
pub mod proc;
pub mod process_image_replacement;
pub mod sched;

#[cfg(not(target_arch = "wasm32"))]
pub use fb::ConsoleWriter;

#[cfg(target_arch = "wasm32")]
pub struct ConsoleWriter;
#[cfg(target_arch = "wasm32")]
impl core::fmt::Write for ConsoleWriter {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut bytes = s.as_bytes();
        while !bytes.is_empty() {
            let n = kagiroi_compat_rt::sys_write(1, bytes.as_ptr(), bytes.len())
                .map_err(|_| core::fmt::Error)?;
            if n == 0 || n > bytes.len() {
                return Err(core::fmt::Error);
            }
            bytes = &bytes[n..];
        }
        Ok(())
    }
}
