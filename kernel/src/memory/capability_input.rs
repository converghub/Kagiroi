//! Private copy of a user-supplied capability array before any target effects.
//! Captured bytes confer no authority; callers must retain all existing token,
//! ownership, generation, permission and mapping-transaction checks.

use abi::capability::CapToken;
use alloc::vec::Vec;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CapabilityInputError {
    InvalidRange,
    Capacity,
    Read,
}

pub(crate) fn capture_capability_array(
    source: u64,
    count: usize,
    read: impl FnOnce(u64, &mut [u8]) -> Result<(), ()>,
) -> Result<Vec<CapToken>, CapabilityInputError> {
    let bytes = count
        .checked_mul(core::mem::size_of::<CapToken>())
        .and_then(|bytes| u64::try_from(bytes).ok())
        .filter(|bytes| *bytes != 0)
        .ok_or(CapabilityInputError::InvalidRange)?;
    if source == 0 || source.checked_add(bytes).is_none() {
        return Err(CapabilityInputError::InvalidRange);
    }
    let mut caps = Vec::new();
    caps.try_reserve_exact(count)
        .map_err(|_| CapabilityInputError::Capacity)?;
    caps.resize(count, CapToken::default());
    // repr(C, packed), integer fields only, no padding or invalid bit patterns. All
    // elements are initialized even if the user copy fails part way through.
    const _: () = assert!(core::mem::size_of::<CapToken>() == 16);
    let buffer =
        unsafe { core::slice::from_raw_parts_mut(caps.as_mut_ptr().cast::<u8>(), bytes as usize) };
    read(source, buffer).map_err(|_| CapabilityInputError::Read)?;
    Ok(caps)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    #[test]
    fn one_user_copy_preserves_all_tokens_at_ring_and_framebuffer_sizes() {
        for count in [1, 900, 4096] {
            let calls = Cell::new(0);
            let caps = capture_capability_array(0x1003, count, |base, bytes| {
                assert_eq!(base, 0x1003);
                assert_eq!(bytes.len(), count * 16);
                calls.set(calls.get() + 1);
                for (index, chunk) in bytes.chunks_exact_mut(16).enumerate() {
                    chunk[..4].copy_from_slice(&(index as u32).to_ne_bytes());
                    chunk[4..8].copy_from_slice(&3u32.to_ne_bytes());
                    chunk[8..].copy_from_slice(&(index as u64 ^ 0x1234).to_ne_bytes());
                }
                Ok(())
            })
            .unwrap();
            assert_eq!(calls.get(), 1);
            for (index, cap) in caps.iter().enumerate() {
                assert_eq!({ cap.res_id }, index as u32);
                assert_eq!({ cap.rights }, 3);
                assert_eq!({ cap.mac }, index as u64 ^ 0x1234);
            }
        }
    }

    #[test]
    fn invalid_or_partial_input_cannot_publish_a_snapshot() {
        for (source, count) in [
            (0, 1),
            (0x1000, 0),
            (u64::MAX - 15, 1),
            (0x1000, usize::MAX),
        ] {
            assert_eq!(
                capture_capability_array(source, count, |_, _| panic!("invalid input")),
                Err(CapabilityInputError::InvalidRange)
            );
        }
        assert_eq!(
            capture_capability_array(0x1000, 5, |_, bytes| {
                bytes[..19].fill(0xff);
                Err(())
            }),
            Err(CapabilityInputError::Read)
        );
    }
}
