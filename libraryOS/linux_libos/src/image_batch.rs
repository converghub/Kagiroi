//! The batch of the Kernel's unpublished-image APPLY (652 op 9,
//! `abi::image_replacement`, "KIMGBAT1") as the libOS writes it for its own
//! new image (exec in the libOS, stage exec-L2): Map, Write, MapFd and MapZero
//! into a buffer of any length up to the Kernel's bound. The ABI's own encoder
//! takes a 64 KiB buffer; the libOS's image keeps a smaller one, and this
//! code is built with the image's optimization. Tested against the ABI's
//! decoder on the host.

/// Header (16 bytes) and 16 descriptors (24 bytes each).
pub const PREFIX: usize = 16 + MAX_MUTATIONS * 24;
pub const MAX_MUTATIONS: usize = 16;
/// The Kernel's bound of one batch.
pub const MAX_BYTES: usize = 65_536;
/// One Write's bytes, within one page.
pub const MAX_WRITE: usize = 4096;
const KIND_MAP: u32 = 1;
const KIND_WRITE: u32 = 2;
const KIND_MAP_FD: u32 = 4;
const MAP_FD_BYTES: usize = 24;
const KIND_MAP_ZERO: u32 = 6;

/// A batch being written into `buf`.
pub struct Batch<'a> {
    buf: &'a mut [u8],
    count: usize,
    used: usize,
}

impl<'a> Batch<'a> {
    /// `None` when `buf` cannot hold the prefix or is past the Kernel's bound.
    pub fn new(buf: &'a mut [u8]) -> Option<Self> {
        if !(PREFIX..=MAX_BYTES).contains(&buf.len()) {
            return None;
        }
        let mut batch = Self {
            buf,
            count: 0,
            used: PREFIX,
        };
        batch.reset();
        Some(batch)
    }

    /// Empty again (after the Kernel took the batch).
    pub fn reset(&mut self) {
        self.buf[..PREFIX].fill(0);
        self.buf[..8].copy_from_slice(b"KIMGBAT1");
        self.buf[14..16].copy_from_slice(&1u16.to_le_bytes());
        self.count = 0;
        self.used = PREFIX;
        self.seal();
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The batch's bytes, as the Kernel takes them.
    pub fn bytes(&self) -> &[u8] {
        &self.buf[..self.used]
    }

    fn seal(&mut self) {
        self.buf[8..12].copy_from_slice(&(self.used as u32).to_le_bytes());
        self.buf[12..14].copy_from_slice(&(self.count as u16).to_le_bytes());
    }

    /// Room for one more mutation with `payload` bytes.
    fn fits(&self, payload: usize) -> bool {
        self.count < MAX_MUTATIONS && self.used + payload <= self.buf.len()
    }

    fn descriptor(&mut self, kind: u32, permissions: u32, address: u64, payload: usize) {
        let at = 16 + self.count * 24;
        let d = &mut self.buf[at..at + 24];
        d[0..4].copy_from_slice(&kind.to_le_bytes());
        d[4..8].copy_from_slice(&permissions.to_le_bytes());
        d[8..16].copy_from_slice(&address.to_le_bytes());
        let offset = if payload == 0 { 0 } else { self.used as u32 };
        d[16..20].copy_from_slice(&offset.to_le_bytes());
        d[20..24].copy_from_slice(&(payload as u32).to_le_bytes());
        self.count += 1;
        self.used += payload;
        self.seal();
    }

    /// A fresh page with `permissions`; false when the batch is full.
    pub fn map(&mut self, address: u64, permissions: u32) -> bool {
        if !self.fits(0) {
            return false;
        }
        self.descriptor(KIND_MAP, permissions, address, 0);
        true
    }

    /// A private read-write zero span. The only payload is its byte length.
    pub fn map_zero(&mut self, address: u64, len: u64) -> bool {
        let bytes = len.to_le_bytes();
        if !self.fits(bytes.len()) {
            return false;
        }
        let at = self.used;
        self.buf[at..at + bytes.len()].copy_from_slice(&bytes);
        self.descriptor(KIND_MAP_ZERO, 3, address, bytes.len());
        true
    }

    /// `bytes` (1 to `MAX_WRITE`, within one page) at `address`; false when
    /// the batch is full.
    pub fn write(&mut self, address: u64, bytes: &[u8]) -> bool {
        debug_assert!(!bytes.is_empty() && bytes.len() <= MAX_WRITE);
        if !self.fits(bytes.len()) {
            return false;
        }
        let at = self.used;
        self.buf[at..at + bytes.len()].copy_from_slice(bytes);
        self.descriptor(KIND_WRITE, 0, address, bytes.len());
        true
    }

    /// Pages `[address, address + len)` of the public boot file open as
    /// `fd` from `offset`, read-only (1) or read-execute (5); false when the
    /// batch is full.
    pub fn map_fd(
        &mut self,
        address: u64,
        permissions: u32,
        fd: i32,
        offset: u64,
        len: u64,
    ) -> bool {
        if !self.fits(MAP_FD_BYTES) {
            return false;
        }
        let at = self.used;
        let p = &mut self.buf[at..at + MAP_FD_BYTES];
        p[0..4].copy_from_slice(&fd.to_le_bytes());
        p[4..8].fill(0);
        p[8..16].copy_from_slice(&offset.to_le_bytes());
        p[16..24].copy_from_slice(&len.to_le_bytes());
        self.descriptor(KIND_MAP_FD, permissions, address, MAP_FD_BYTES);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::image_replacement::{
        IMAGE_BATCH_PREFIX_BYTES_V1, ImageBatchViewV1, ImageMutationV1, MAX_IMAGE_BATCH_BYTES_V1,
        MAX_IMAGE_BATCH_MUTATIONS_V1, MAX_IMAGE_BATCH_WRITE_BYTES_V1,
    };

    #[test]
    fn the_layout_is_the_abis() {
        assert_eq!(PREFIX, IMAGE_BATCH_PREFIX_BYTES_V1);
        assert_eq!(MAX_MUTATIONS, MAX_IMAGE_BATCH_MUTATIONS_V1);
        assert_eq!(MAX_BYTES, MAX_IMAGE_BATCH_BYTES_V1);
        assert_eq!(MAX_WRITE, MAX_IMAGE_BATCH_WRITE_BYTES_V1);
        assert_eq!(
            crate::loader::INTERP_BASE,
            abi::image_replacement::OWN_MAP_FD_LAZY_START_V1
        );
        assert_eq!(crate::loader::LOAD_LIMIT, abi::linux_memory::BREAK_BASE_V1);
    }

    #[test]
    fn a_private_zero_span_has_one_length_and_belongs_only_to_the_own_form() {
        let mut buf = [0xff; PREFIX + 8];
        let mut batch = Batch::new(&mut buf).unwrap();
        let len = 0x2812_3000;
        let address = crate::loader::LOAD_LIMIT - len;
        assert!(batch.map_zero(address, len));
        assert!(!batch.map_zero(crate::loader::INTERP_BASE, 4096));
        let view = ImageBatchViewV1::decode(batch.bytes()).unwrap();
        assert_eq!(view.len(), 1);
        let span = view.mutations().next().unwrap();
        assert_eq!(span, ImageMutationV1::MapZero { address, len });
        assert!(span.in_own_form_v1());
        assert!(!span.in_server_form_v1());
        assert_eq!(span.range(), (address, len as usize));
    }

    #[test]
    fn the_abi_decodes_what_the_libos_writes_and_a_full_batch_takes_nothing() {
        let mut buf = vec![0xeeu8; 9000];
        let mut batch = Batch::new(&mut buf).unwrap();
        assert!(batch.is_empty());
        assert!(
            ImageBatchViewV1::decode(batch.bytes()).is_err(),
            "an empty batch is no batch"
        );
        assert!(batch.map(0x40_0000, 5));
        assert!(batch.write(0x40_0010, &[7; 4080]));
        assert!(batch.map(
            0x3_7fff_e000,
            abi::image_replacement::INITIAL_STACK_MAP_RW_V1
        ));
        assert!(batch.write(0x3_7fff_e000, &[9; 4096]));
        // The buffer is full for another page of bytes, not for a Map.
        assert!(!batch.write(0x50_0000, &[1; 1000]));
        assert!(batch.map(0x50_0000, 3));
        let view = ImageBatchViewV1::decode(batch.bytes()).unwrap();
        let got: Vec<_> = view.mutations().collect();
        assert_eq!(got.len(), 5);
        assert_eq!(
            got[0],
            ImageMutationV1::Map {
                address: 0x40_0000,
                permissions: 5
            }
        );
        assert_eq!(
            got[1],
            ImageMutationV1::Write {
                address: 0x40_0010,
                bytes: &[7; 4080]
            }
        );
        assert_eq!(
            got[3],
            ImageMutationV1::Write {
                address: 0x3_7fff_e000,
                bytes: &[9; 4096]
            }
        );
        batch.reset();
        assert!(batch.is_empty());
        for i in 0..MAX_MUTATIONS as u64 {
            assert!(batch.map(i * 4096 + 4096, 1));
        }
        assert!(!batch.map(0x9000_0000, 1));
        assert_eq!(ImageBatchViewV1::decode(batch.bytes()).unwrap().len(), 16);
        assert!(Batch::new(&mut [0u8; PREFIX - 1]).is_none());
        assert!(Batch::new(&mut vec![0u8; MAX_BYTES + 1]).is_none());
    }
}
