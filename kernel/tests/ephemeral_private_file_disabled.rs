//! Erasure of secret bytes, for callers which take ownership of a buffer.

extern crate alloc;

#[path = "../src/cap/secret_bytes.rs"]
pub(crate) mod secret_bytes;
#[test]
fn production_zeroizer_covers_the_complete_requested_slice() {
    let mut bytes = [0xa5; 34];
    secret_bytes::zeroize(&mut bytes[1..33]);
    assert_eq!(bytes[0], 0xa5);
    assert_eq!(&bytes[1..33], &[0; 32]);
    assert_eq!(bytes[33], 0xa5);
}
