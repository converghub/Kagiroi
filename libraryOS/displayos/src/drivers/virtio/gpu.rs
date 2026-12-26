//! Minimal virtio-gpu 2D driver for DisplayOS (virtio-vga / virtio-gpu-pci).
//! Focus: GET_DISPLAY_INFO -> RESOURCE_CREATE_2D -> ATTACH_BACKING -> SET_SCANOUT -> TRANSFER/FLUSH.

include!("gpu/prelude_types.rs");
mod patches;
pub(crate) mod present_trace;
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
mod repaint;
mod virgl;
mod virgl_composition;
include!("gpu/local_close.rs");
include!("gpu/backing.rs");
include!("gpu/queue_runtime.rs");
include!("gpu/virgl_runtime.rs");
include!("gpu/composition_runtime.rs");
include!("gpu/debug_state.rs");
include!("gpu/present_ops.rs");
include!("gpu/display_mode.rs");
include!("gpu/picture.rs");
include!("gpu/init_path.rs");
