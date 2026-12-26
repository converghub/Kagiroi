mod pci_layout;
mod queue;
mod rx;
mod stats;
mod transport;
pub(crate) use transport::stream_rx::ReceiveStream as DatagramQueue;
mod tx;

pub(crate) use queue::{VirtqDesc, clear_net_hdr};
pub(crate) use transport::*;
