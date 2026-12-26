//! Generation-bound IOMMU mechanism. AArch64 drives a Virtio-IOMMU. x86_64 has
//! no backend: it stays disabled, and every DMA publication fails closed.
#![allow(dead_code)]

mod arch;
mod backend;
pub mod dma;
#[cfg(not(test))]
pub mod fw_cfg;
#[cfg(test)]
pub(in crate::iommu) mod fw_cfg {}
#[cfg(any(test, target_arch = "aarch64"))]
mod activation_denied;
mod activation_fault;
mod state;
mod virtio_fault;
mod virtio_mapping;
mod virtio_probe;
mod virtio_protocol;
mod virtio_queue;

#[cfg(any(test, target_arch = "x86_64"))]
pub(crate) use arch::enforcement_mode;
#[cfg(not(test))]
pub(crate) use arch::init;

extern crate alloc;

pub(crate) fn backend_label() -> &'static str {
    arch::backend_label()
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(crate) use arch::aarch64::virtio::QueueMemory as ControllerQueueMemory;

#[cfg(any(test, target_arch = "aarch64"))]
pub(crate) mod authority;
