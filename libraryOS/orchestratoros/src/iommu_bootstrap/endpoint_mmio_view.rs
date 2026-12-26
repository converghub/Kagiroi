//! Addresses of one endpoint's device windows inside the receiver's exact
//! MMIO projection. Data only: every access goes through the receiver's lease.
use abi::endpoint_mmio as mmio;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct View {
    pub descriptor: mmio::Descriptor,
    pub common: u64,
    pub notify: u64,
    pub notify_len: u32,
    pub notify_multiplier: u32,
    pub isr: u64,
    pub device: u64,
}
