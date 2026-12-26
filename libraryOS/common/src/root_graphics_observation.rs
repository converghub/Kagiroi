//! Immutable Root → Diagnostics → Display observation on already granted pages.
//! The standard three-device profile uses the Root receiver page and the
//! Diagnostics control page. Other profiles have separate control-page owners.
use abi::klog2::KlogRootGraphicsDisplayInfoV1;
use core::sync::atomic::{AtomicU64, Ordering};

const OFFSET: usize = 2880;
const PUBLISHED: u64 = u64::from_le_bytes(*b"KGRGPU01");
const _: () = assert!(
    crate::input_bootstrap_export::NORMAL_DMA_MAILBOX_OFFSET
        + abi::iommu_activation::NormalDmaAudit::WIRE_BYTES
        <= OFFSET
        && OFFSET + 8 + KlogRootGraphicsDisplayInfoV1::WIRE_BYTES
            <= crate::input_create_diagnostic::OFFSET
);

/// Bytes read from a granted page while observing the publication tag and payload.
pub fn is_record_offset(offset: u64) -> bool {
    (OFFSET as u64..(OFFSET + 8 + KlogRootGraphicsDisplayInfoV1::WIRE_BYTES) as u64)
        .contains(&offset)
}

fn is_observation_page(base: usize) -> bool {
    base == crate::input_bootstrap_export::RECEIVER_IO_BASE
        || base == crate::input_target_window::BASE + 4096
}

/// Read Root’s once-published slot (Diagnostics) or its immutable relay (Display).
///
/// # Safety
/// The caller must retain the role’s read grant and the page mapping at the supplied
/// base. Only its designated writer may modify the slot, and only before publication.
pub unsafe fn read(base: usize) -> Option<KlogRootGraphicsDisplayInfoV1> {
    if !is_observation_page(base) {
        return None;
    }
    unsafe { read_slot(base) }
}

unsafe fn read_slot(base: usize) -> Option<KlogRootGraphicsDisplayInfoV1> {
    let tag = unsafe { &*((base + OFFSET) as *const AtomicU64) };
    if tag.load(Ordering::Acquire) != PUBLISHED {
        return None;
    }
    let bytes = unsafe {
        core::ptr::read_volatile(
            (base + OFFSET + 8) as *const [u8; KlogRootGraphicsDisplayInfoV1::WIRE_BYTES],
        )
    };
    KlogRootGraphicsDisplayInfoV1::decode(&bytes)
}

/// Publish the Root completion, or relay its verified payload from Diagnostics.
///
/// # Safety
/// The caller must hold the existing write grant and an exclusive writer for the
/// slot at this mapped base. The slot starts zeroed and is immutable once published.
pub unsafe fn publish(base: usize, record: KlogRootGraphicsDisplayInfoV1) -> bool {
    is_observation_page(base) && unsafe { publish_slot(base, record) }
}

unsafe fn publish_slot(base: usize, record: KlogRootGraphicsDisplayInfoV1) -> bool {
    let tag = unsafe { &*((base + OFFSET) as *const AtomicU64) };
    let bytes = record.encode();
    if tag.load(Ordering::Acquire) != 0 || KlogRootGraphicsDisplayInfoV1::decode(&bytes).is_none() {
        return false;
    }
    unsafe {
        core::ptr::write_volatile(
            (base + OFFSET + 8) as *mut [u8; KlogRootGraphicsDisplayInfoV1::WIRE_BYTES],
            bytes,
        )
    };
    tag.store(PUBLISHED, Ordering::Release);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::proof::Digest256;

    #[test]
    fn root_graphics_slot_preserves_the_first_exact_payload_and_adjacent_regions() {
        #[repr(align(4096))]
        struct Page([u8; 4096]);
        let mut page = Page([0; 4096]);
        let base = page.0.as_mut_ptr() as usize;
        let record = KlogRootGraphicsDisplayInfoV1 {
            generation: 2,
            identity: Digest256([1; 32]),
            nonce: 3,
            backend_incarnation: 4,
            endpoint: 40,
            endpoint_resource: 6,
            endpoint_generation: 7,
            mapping_generation: 8,
            address_incarnation: 9,
            enabled_scanouts: 1,
            response_digest: Digest256([10; 32]),
            activation_commit_digest: Digest256([11; 32]),
        };
        // The aligned local page has one writer. The public interface refuses its
        // address, and the private slot operations below exercise the actual bytes.
        unsafe {
            assert!(read(base).is_none());
            assert!(!publish(base, record));
            assert!(read_slot(base).is_none());
            assert!(!publish_slot(
                base,
                KlogRootGraphicsDisplayInfoV1 {
                    enabled_scanouts: 0,
                    ..record
                }
            ));
            assert!(publish_slot(base, record));
            assert!(!publish_slot(
                base,
                KlogRootGraphicsDisplayInfoV1 {
                    nonce: 99,
                    ..record
                }
            ));
            assert_eq!(read_slot(base), Some(record));
        }
        assert!(page.0[..OFFSET].iter().all(|b| *b == 0));
        assert!(
            page.0[OFFSET + 8 + KlogRootGraphicsDisplayInfoV1::WIRE_BYTES..]
                .iter()
                .all(|b| *b == 0)
        );
        for byte in [0, 100, 103, 168, 175] {
            let mut changed = record.encode();
            changed[byte] ^= 1;
            assert!(KlogRootGraphicsDisplayInfoV1::decode(&changed).is_none());
        }
        assert!(KlogRootGraphicsDisplayInfoV1::decode(&record.encode()[1..]).is_none());
    }
}
