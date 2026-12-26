//! Full stop records selected by an immutable, trusted program mode.
//! Decoding grants no DMA, process, retirement or ACK authority.
use super::{Record, STOPPED, STOPPED_SEQUENCE, Stopped, record_digest};
use crate::mac_graphics_gpu::GpuStoppedV1;
use abi::proof::Digest256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedStoppedMode {
    Cpu2d,
    Virgl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Payload {
    Cpu2d(Stopped),
    Virgl(GpuStoppedV1),
}

/// Retains the complete validated payload and its original record digest.
/// The base is borrowed; it is never re-encoded to manufacture an ACK digest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValidatedStoppedRecordV1 {
    payload: Payload,
    digest: Digest256,
}
impl ValidatedStoppedRecordV1 {
    pub fn decode(expected: ExpectedStoppedMode, record: &Record) -> Option<Self> {
        if record.kind != STOPPED
            || record.sequence != STOPPED_SEQUENCE
            || record.length > super::MAX_PAYLOAD
        {
            return None;
        }
        let bytes = &record.payload[..record.length];
        if record.digest != record_digest(record.sequence, record.kind, bytes) {
            return None;
        }
        let payload = match expected {
            ExpectedStoppedMode::Cpu2d => {
                Payload::Cpu2d(Stopped::decode(bytes).filter(Stopped::valid)?)
            }
            ExpectedStoppedMode::Virgl => Payload::Virgl(GpuStoppedV1::decode(bytes)?),
        };
        Some(Self {
            payload,
            digest: record.digest,
        })
    }
    pub fn base(&self) -> &Stopped {
        match &self.payload {
            Payload::Cpu2d(base) => base,
            Payload::Virgl(gpu) => &gpu.stopped,
        }
    }
    pub fn full_digest(&self) -> Digest256 {
        self.digest
    }
    pub fn mode(&self) -> ExpectedStoppedMode {
        match self.payload {
            Payload::Cpu2d(_) => ExpectedStoppedMode::Cpu2d,
            Payload::Virgl(_) => ExpectedStoppedMode::Virgl,
        }
    }
}

// Data-only input closure mechanism. These helpers intentionally do not check
// the GPU close or program mode. Each record applies its explicit GPU predicate.
impl Stopped {
    pub(crate) fn input_dma_irq_close_valid(&self) -> bool {
        self.scope.valid()
            && !self.ready_digest.is_zero()
            && !self.input_digest.is_zero()
            && !self.binding_digest.is_zero()
            && self.unmap_mask == 3
            && self.reset_mask == 3
            && self.quiesced_mask == 3
            && (0..2).all(|i| {
                self.dma[i].valid()
                    && self.dma[i].phase == abi::endpoint_dma::DISABLED
                    && self.dma[i].owner_pid == self.scope.target_pid
                    && self.dma[i].namespace == self.scope.namespace
                    && self.dma[i].domain_epoch == self.scope.domain_epoch
                    && self.dma[i].address_root == self.scope.address_root
                    && self.irqs[i].valid()
                    && self.irqs[i].operation == abi::pci_irq::RETIRE_LINE
                    && self.irqs[i].phase == abi::pci_irq::RETIRED
                    && self.irqs[i].owner_pid == self.scope.target_pid
                    && self.irqs[i].address_root == self.scope.address_root
                    && self.irqs[i].lost == 0
                    && self.dma[i].irq_resource == (0x10000000 | self.irqs[i].intid)
                    && self.dma[i].irq_incarnation == self.irqs[i].resource_incarnation
                    && self.dma[i].irq_ring_generation == self.irqs[i].ring_generation
            })
    }
    pub(crate) fn input_dma_irq_close_matches(
        &self,
        ready: &super::Ready,
        ready_digest: Digest256,
        input_digest: Digest256,
    ) -> bool {
        self.input_dma_irq_close_valid()
            && ready.valid()
            && self.scope == ready.scope
            && self.binding_digest == ready.binding_digest
            && self.ready_digest == ready_digest
            && self.input_digest == input_digest
            && self.unmap_mask == 3
            && self.reset_mask == 3
            && self.quiesced_mask == 3
            && (0..2).all(|i| {
                self.dma[i].valid()
                    && self.dma[i].phase == abi::endpoint_dma::DISABLED
                    && self.dma[i].same_scope(&ready.devices[i].dma)
                    && self.irqs[i].valid()
                    && self.irqs[i].operation == abi::pci_irq::RETIRE_LINE
                    && self.irqs[i].phase == abi::pci_irq::RETIRED
                    && self.irqs[i].lost == 0
                    && super::same_irq(&self.irqs[i], &ready.devices[i].irq)
            })
    }
}
