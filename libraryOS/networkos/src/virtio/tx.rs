use super::transport::{TxPublicationErrorV1, TxPublicationReceiptV1, TxPublicationResultV1};
use super::{NET_BUF_STRIDE, TX_HDR_LEN, VirtioNet, VirtqDesc, clear_net_hdr};
use crate::arch::flush_cache_range;
use libos_common::Error;

const fn tx_payload_fits_v1(payload_len: usize) -> bool {
    payload_len <= NET_BUF_STRIDE.saturating_sub(TX_HDR_LEN)
}

impl VirtioNet {
    pub(super) fn tx_send(&mut self, frame: &[u8]) -> TxPublicationResultV1 {
        if !self.has_device_lease() {
            return Err(TxPublicationErrorV1::Rejected(Error::PermissionDenied));
        }
        if let Err(failure) = self.validate_dataplane_generation() {
            self.quarantine_queue_contract(failure);
            return Err(TxPublicationErrorV1::QueueContract(failure));
        }
        if !tx_payload_fits_v1(frame.len()) {
            self.net_stats.note_drop();
            return Err(TxPublicationErrorV1::Rejected(Error::InvalidArgument));
        }
        // RX processing can produce ACKs before the poll loop reaches TX retirement.
        // Recheck already completed descriptors before reporting backpressure.
        if self.tx.is_full()
            && let Err(failure) = self.tx.retire_completed_tx(usize::from(self.tx.size))
        {
            self.quarantine_queue_contract(failure);
            return Err(TxPublicationErrorV1::QueueContract(failure));
        }
        if self.tx.is_incarnation_exhausted()
            && let Err(failure) = self.renew_exhausted_queue(1)
        {
            self.quarantine_queue_contract(failure);
            return Err(TxPublicationErrorV1::QueueContract(failure));
        }
        if self.tx.is_full() {
            self.net_stats.note_drop();
            return Err(TxPublicationErrorV1::Rejected(Error::WouldBlock));
        }
        let idx = self
            .tx
            .next_idle_descriptor()
            .ok_or(TxPublicationErrorV1::Rejected(Error::WouldBlock))?;
        let (buf_ptr, buf_phys) = self.tx.buf_ptr(idx);
        let total_len;
        unsafe {
            clear_net_hdr(buf_ptr);
            let dst = buf_ptr.add(TX_HDR_LEN);
            core::ptr::write_bytes(dst, 0, NET_BUF_STRIDE - TX_HDR_LEN);
            core::ptr::copy_nonoverlapping(frame.as_ptr(), dst, frame.len());
            let padded_payload_len = core::cmp::max(frame.len(), 60);
            total_len = TX_HDR_LEN + padded_payload_len;

            let desc = self.tx.desc_mut(idx);
            core::ptr::write_volatile(
                desc,
                VirtqDesc {
                    addr: buf_phys,
                    len: total_len as u32,
                    flags: 0,
                    next: 0,
                },
            );
            flush_cache_range(buf_ptr, total_len);
            flush_cache_range(desc as *const u8, core::mem::size_of::<VirtqDesc>());
        }
        let prepared = match self.tx.prepare_descriptor(idx, 0, total_len as u32) {
            Ok(prepared) => prepared,
            Err(failure) => {
                self.quarantine_queue_contract(failure);
                return Err(TxPublicationErrorV1::QueueContract(failure));
            }
        };
        let publication = match self.tx.publish_prepared(prepared) {
            Ok(publication) => publication,
            Err(failure) => {
                self.quarantine_queue_contract(failure);
                return Err(TxPublicationErrorV1::QueueContract(failure));
            }
        };
        if let Err(error) = self.notify_queue(1) {
            if let Err(failure) = self.tx.record_notify_indeterminate(publication) {
                self.quarantine_queue_contract(failure);
                return Err(TxPublicationErrorV1::QueueContract(failure));
            }
            return Err(self.quarantine_indeterminate_tx(publication, error));
        }
        if let Err(failure) = self.tx.record_notify_submitted(publication) {
            self.quarantine_queue_contract(failure);
            return Err(TxPublicationErrorV1::QueueContract(failure));
        }
        self.net_stats.note_tx(frame.len());
        Ok(TxPublicationReceiptV1 { publication })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tx_payload_capacity_includes_virtio_header() {
        assert!(tx_payload_fits_v1(NET_BUF_STRIDE - TX_HDR_LEN));
        assert!(!tx_payload_fits_v1(NET_BUF_STRIDE - TX_HDR_LEN + 1));
        assert!(!tx_payload_fits_v1(NET_BUF_STRIDE));
    }
}
