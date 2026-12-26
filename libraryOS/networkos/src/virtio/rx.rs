use super::queue::QueuePublicationIdentityV1;
use super::{
    ETHERNET_HEADER_LEN, NET_BUF_STRIDE, VIRTQ_DESC_F_WRITE, VirtioNet, VirtqDesc, clear_net_hdr,
};
use alloc::vec::Vec;
use libos_common::{Error, Result};

impl VirtioNet {
    pub(super) fn fill_rx_buffers(&mut self) -> Result<Vec<QueuePublicationIdentityV1>> {
        let mut publications = Vec::new();
        publications
            .try_reserve_exact(usize::from(self.rx.size))
            .map_err(|_| Error::IOError)?;
        for i in 0..self.rx.size {
            let (buf_ptr, buf_phys) = self.rx.buf_ptr(i);
            unsafe {
                clear_net_hdr(buf_ptr);
                let desc = self.rx.desc_mut(i);
                core::ptr::write_volatile(
                    desc,
                    VirtqDesc {
                        addr: buf_phys,
                        len: NET_BUF_STRIDE as u32,
                        flags: VIRTQ_DESC_F_WRITE,
                        next: 0,
                    },
                );
            }
            let min_used_len = self
                .rx_hdr_len
                .checked_add(ETHERNET_HEADER_LEN)
                .and_then(|len| u32::try_from(len).ok())
                .ok_or(Error::InvalidArgument)?;
            let prepared = self
                .rx
                .prepare_descriptor(i, min_used_len, NET_BUF_STRIDE as u32)
                .map_err(|_| Error::IOError)?;
            let publication = self
                .rx
                .publish_prepared(prepared)
                .map_err(|_| Error::IOError)?;
            publications.push(publication);
        }
        Ok(publications)
    }
}
