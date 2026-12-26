#[path = "framebuffer/mod.rs"]
pub mod framebuffer;
pub mod input;
pub mod ram_caps;
pub mod virtio;

pub use input::{keyboard, mouse, virtio_input};
pub use virtio::gpu as virtio_gpu;
