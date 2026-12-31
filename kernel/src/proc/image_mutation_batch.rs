//! Validate and apply ranges in a batch to one unpublished image.

extern crate alloc;

/// Mechanism only: the caller owns one unpublished stage and its private
/// builder slot. ELF interpretation and mutation grouping stay in libOS.
pub(crate) trait UnpublishedImageMutationTargetV1 {
    type Error;
    fn validate_range(&self, address: u64, byte_len: usize) -> Result<(), Self::Error>;
    fn map_page(&mut self, address: u64, permissions: u32) -> Result<(), Self::Error>;
    fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), Self::Error>;
    /// Bind pages to the immutable range pinned by the builder's grant.
    fn map_boot(
        &mut self,
        address: u64,
        permissions: u32,
        file_offset: u64,
        len: u64,
    ) -> Result<(), Self::Error>;
    /// Bind pages to a readable file in the owner's descriptor table.
    /// The target validates source authority.
    fn map_fd(&mut self, span: OwnFileSpanV1) -> Result<(), Self::Error>;
    /// Reserve a private read-write range for demand-zero faults.
    fn map_zero(&mut self, address: u64, len: u64) -> Result<(), Self::Error>;
    fn map_prefix(
        &mut self,
        address: u64,
        permissions: u32,
        bytes: &[u8],
    ) -> Result<(), Self::Error> {
        self.map_page(address, permissions)?;
        self.write(address, bytes)
    }
}

/// A MapFd mutation of the caller's own form.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct OwnFileSpanV1 {
    pub(crate) address: u64,
    pub(crate) permissions: u32,
    pub(crate) fd: i32,
    pub(crate) file_offset: u64,
    pub(crate) len: u64,
}

/// All geometry checks precede the first effect. State-dependent failures
/// leave earlier new pages in the same stage's existing allocation journal.
pub(crate) fn apply_unpublished_image_batch_v1<T: UnpublishedImageMutationTargetV1>(
    target: &mut T,
    batch: abi::image_replacement::ImageBatchViewV1<'_>,
) -> Result<(), T::Error> {
    for mutation in batch.mutations() {
        let (address, len) = mutation.range();
        target.validate_range(address, len)?;
    }
    let mut mutations = batch.mutations().peekable();
    while let Some(mutation) = mutations.next() {
        match mutation {
            abi::image_replacement::ImageMutationV1::Map {
                address,
                permissions,
            } => {
                if let Some(abi::image_replacement::ImageMutationV1::Write {
                    address: start,
                    bytes,
                }) = mutations.peek().copied()
                    && start == address
                {
                    target.map_prefix(address, permissions, bytes)?;
                    mutations.next();
                } else {
                    target.map_page(address, permissions)?;
                }
            }
            abi::image_replacement::ImageMutationV1::Write { address, bytes } => {
                target.write(address, bytes)?;
            }
            abi::image_replacement::ImageMutationV1::MapBoot {
                address,
                permissions,
                file_offset,
                len,
            } => {
                target.map_boot(address, permissions, file_offset, len)?;
            }
            abi::image_replacement::ImageMutationV1::MapFd {
                address,
                permissions,
                fd,
                file_offset,
                len,
            } => {
                target.map_fd(OwnFileSpanV1 {
                    address,
                    permissions,
                    fd,
                    file_offset,
                    len,
                })?;
            }
            abi::image_replacement::ImageMutationV1::MapZero { address, len } => {
                target.map_zero(address, len)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};
    #[test]
    fn only_an_adjacent_map_with_a_matching_page_prefix_is_fused() {
        use abi::image_replacement::{
            ImageBatchEncoderV1, ImageBatchViewV1, ImageMutationV1, MAX_IMAGE_BATCH_BYTES_V1,
        };
        struct Target(Vec<(char, u64, usize)>);
        impl UnpublishedImageMutationTargetV1 for Target {
            type Error = ();
            fn map_fd(&mut self, _: super::OwnFileSpanV1) -> Result<(), ()> {
                Err(())
            }
            fn map_zero(&mut self, _: u64, _: u64) -> Result<(), ()> {
                Err(())
            }
            fn validate_range(&self, _: u64, _: usize) -> Result<(), ()> {
                Ok(())
            }
            fn map_page(&mut self, address: u64, _: u32) -> Result<(), ()> {
                self.0.push(('m', address, 0));
                Ok(())
            }
            fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), ()> {
                self.0.push(('w', address, bytes.len()));
                Ok(())
            }
            fn map_boot(&mut self, address: u64, _: u32, _: u64, len: u64) -> Result<(), ()> {
                self.0.push(('s', address, len as usize));
                Ok(())
            }
            fn map_prefix(
                &mut self,
                address: u64,
                permissions: u32,
                bytes: &[u8],
            ) -> Result<(), ()> {
                assert_eq!(permissions, 5);
                assert_eq!(bytes, b"ELF");
                self.0.push(('f', address, bytes.len()));
                Ok(())
            }
        }
        let mut storage = vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut storage).unwrap();
        for mutation in [
            ImageMutationV1::Map {
                address: 0x400000,
                permissions: 5,
            },
            ImageMutationV1::Write {
                address: 0x400000,
                bytes: b"ELF",
            },
            ImageMutationV1::Map {
                address: 0x401000,
                permissions: 1,
            },
            ImageMutationV1::Write {
                address: 0x401001,
                bytes: b"tail",
            },
        ] {
            encoder.push(&mut storage, mutation).unwrap();
        }
        let frame = ImageBatchViewV1::decode(encoder.bytes(&storage).unwrap()).unwrap();
        let mut target = Target(Vec::new());
        apply_unpublished_image_batch_v1(&mut target, frame).unwrap();
        assert_eq!(
            target.0,
            [('f', 0x400000, 3), ('m', 0x401000, 0), ('w', 0x401001, 4)]
        );
    }

    #[test]
    fn a_file_span_is_checked_whole_before_any_effect_and_reaches_the_target_as_sent() {
        use abi::image_replacement::{
            ImageBatchEncoderV1, ImageBatchViewV1, ImageMutationV1, MAX_IMAGE_BATCH_BYTES_V1,
        };
        use core::cell::RefCell;
        #[derive(Default)]
        struct Target {
            checked: RefCell<Vec<(u64, usize)>>,
            refused: Option<u64>,
            fail_span: bool,
            effects: Vec<(char, u64, usize)>,
            span: Option<(u32, u64, u64)>,
        }
        impl UnpublishedImageMutationTargetV1 for Target {
            type Error = u16;
            fn map_fd(&mut self, _: super::OwnFileSpanV1) -> Result<(), u16> {
                Err(22)
            }
            fn map_zero(&mut self, address: u64, len: u64) -> Result<(), u16> {
                if self.fail_span {
                    return Err(16);
                }
                self.effects.push(('z', address, len as usize));
                Ok(())
            }
            fn validate_range(&self, address: u64, len: usize) -> Result<(), u16> {
                self.checked.borrow_mut().push((address, len));
                if Some(address) == self.refused {
                    Err(22)
                } else {
                    Ok(())
                }
            }
            fn map_page(&mut self, address: u64, _: u32) -> Result<(), u16> {
                self.effects.push(('m', address, 4096));
                Ok(())
            }
            fn write(&mut self, address: u64, bytes: &[u8]) -> Result<(), u16> {
                self.effects.push(('w', address, bytes.len()));
                Ok(())
            }
            fn map_boot(
                &mut self,
                address: u64,
                permissions: u32,
                file_offset: u64,
                len: u64,
            ) -> Result<(), u16> {
                if self.fail_span {
                    return Err(13);
                }
                self.effects.push(('s', address, len as usize));
                self.span = Some((permissions, file_offset, len));
                Ok(())
            }
            fn map_prefix(&mut self, _: u64, _: u32, _: &[u8]) -> Result<(), u16> {
                panic!("a file span is never fused with a neighbouring map or write");
            }
        }
        const PAGE: u64 = 0x3_1000_0000;
        const SPAN: u64 = 0x3_1000_1000;
        let mut storage = vec![0; MAX_IMAGE_BATCH_BYTES_V1];
        let mut encoder = ImageBatchEncoderV1::new(&mut storage).unwrap();
        for mutation in [
            ImageMutationV1::Map {
                address: PAGE,
                permissions: 5,
            },
            ImageMutationV1::MapBoot {
                address: SPAN,
                permissions: 5,
                file_offset: 0x1000,
                len: 0x3000,
            },
            ImageMutationV1::Write {
                address: SPAN + 0x3000,
                bytes: b"tail",
            },
        ] {
            encoder.push(&mut storage, mutation).unwrap();
        }
        let wire = encoder.bytes(&storage).unwrap();
        let batch = || ImageBatchViewV1::decode(wire).unwrap();

        // A refused span stops the batch before the page ahead of it is mapped.
        let mut refused = Target {
            refused: Some(SPAN),
            ..Target::default()
        };
        assert_eq!(
            apply_unpublished_image_batch_v1(&mut refused, batch()),
            Err(22)
        );
        assert!(refused.effects.is_empty());
        // The whole span, not its first page, is what the target was asked to admit.
        assert_eq!(*refused.checked.borrow(), [(PAGE, 4096), (SPAN, 0x3000)]);

        let mut target = Target::default();
        apply_unpublished_image_batch_v1(&mut target, batch()).unwrap();
        assert_eq!(
            *target.checked.borrow(),
            [(PAGE, 4096), (SPAN, 0x3000), (SPAN + 0x3000, 4)]
        );
        assert_eq!(
            target.effects,
            [
                ('m', PAGE, 4096),
                ('s', SPAN, 0x3000),
                ('w', SPAN + 0x3000, 4)
            ]
        );
        // The dispatcher interprets nothing: the target receives the span as sent.
        assert_eq!(target.span, Some((5, 0x1000, 0x3000)));

        // The target's own refusal of the file is the batch's result.
        let mut failing = Target {
            fail_span: true,
            ..Target::default()
        };
        assert_eq!(
            apply_unpublished_image_batch_v1(&mut failing, batch()),
            Err(13)
        );
        assert_eq!(failing.effects, [('m', PAGE, 4096)]);

        // Even a large reservation must be checked in full before the first
        // effect, preserved as one span and never fused with a write.
        let mut encoder = ImageBatchEncoderV1::new(&mut storage).unwrap();
        const ZERO: u64 = 0x3_0010_0000;
        const LEN: usize = 0x2800_0000;
        for mutation in [
            ImageMutationV1::Map {
                address: ZERO - 4096,
                permissions: 3,
            },
            ImageMutationV1::MapZero {
                address: ZERO,
                len: LEN as u64,
            },
            ImageMutationV1::Write {
                address: ZERO,
                bytes: b"test",
            },
        ] {
            encoder.push(&mut storage, mutation).unwrap();
        }
        let batch = ImageBatchViewV1::decode(encoder.bytes(&storage).unwrap()).unwrap();
        let mut refused = Target {
            refused: Some(ZERO),
            ..Target::default()
        };
        assert_eq!(
            apply_unpublished_image_batch_v1(&mut refused, batch),
            Err(22)
        );
        assert_eq!(
            *refused.checked.borrow(),
            [(ZERO - 4096, 4096), (ZERO, LEN)]
        );
        assert!(refused.effects.is_empty());
        let mut accepted = Target::default();
        apply_unpublished_image_batch_v1(&mut accepted, batch).unwrap();
        assert_eq!(
            accepted.effects,
            [('m', ZERO - 4096, 4096), ('z', ZERO, LEN), ('w', ZERO, 4)]
        );
        let mut failed = Target {
            fail_span: true,
            ..Target::default()
        };
        assert_eq!(
            apply_unpublished_image_batch_v1(&mut failed, batch),
            Err(16)
        );
        assert_eq!(failed.effects, [('m', ZERO - 4096, 4096)]);
    }
}
