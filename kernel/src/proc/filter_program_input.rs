//! A bounded assembly buffer for a caller-owned immutable filter program.
extern crate alloc;

use abi::errno::{EINVAL, ENOMEM, ENOSPC, ESTALE};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

static NEXT_INPUT: AtomicU64 = AtomicU64::new(1);

pub(crate) struct FilterProgramInput<C> {
    token: u64,
    expected: usize,
    bytes: Vec<u8>,
    pub(crate) context: C,
}

impl<C> FilterProgramInput<C> {
    pub(crate) fn new(context: C, expected: usize, limit: usize) -> Result<Self, isize> {
        if !(1..=limit).contains(&expected) {
            return Err(-EINVAL);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(expected).map_err(|_| -ENOMEM)?;
        let token = NEXT_INPUT
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                (old < isize::MAX as u64).then_some(old + 1)
            })
            .map_err(|_| -ENOSPC)?;
        Ok(Self {
            token,
            expected,
            bytes,
            context,
        })
    }

    pub(crate) fn token(&self) -> u64 {
        self.token
    }

    pub(crate) fn can_write(&self, token: u64, offset: usize, len: usize) -> Result<(), isize> {
        if self.token != token || offset != self.bytes.len() {
            return Err(-ESTALE);
        }
        if len == 0 || len > self.expected - self.bytes.len() {
            return Err(-EINVAL);
        }
        Ok(())
    }

    pub(crate) fn write(&mut self, token: u64, offset: usize, bytes: &[u8]) -> Result<(), isize> {
        self.can_write(token, offset, bytes.len())?;
        // The full capacity was reserved before issuing the token.
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    pub(crate) fn complete(&self) -> bool {
        self.bytes.len() == self.expected
    }

    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(test)]
#[test]
fn a_filter_draft_accepts_one_ordered_stream_of_the_exact_expected_length() {
    let mut input = FilterProgramInput::new(19, 4, 8).unwrap();
    assert_eq!(input.context, 19);
    let token = input.token();
    assert_eq!(input.write(token + 1, 0, b"a"), Err(-ESTALE));
    assert_eq!(input.write(token, 1, b"a"), Err(-ESTALE));
    assert_eq!(input.write(token, 0, b"ab"), Ok(()));
    assert!(!input.complete());
    assert_eq!(input.write(token, 0, b"ab"), Err(-ESTALE));
    assert_eq!(input.write(token, 2, b"cde"), Err(-EINVAL));
    assert_eq!(input.write(token, 2, b"cd"), Ok(()));
    assert!(input.complete());
    assert_eq!(input.into_bytes(), b"abcd");
}
