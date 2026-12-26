//! FIPS 204 ML-DSA-87 wire encoding used by Kagiroi signers and verifiers.
#![no_std]
#![forbid(unsafe_code)]

#[cfg(feature = "pkcs8")]
pub use ml_dsa::pkcs8;
pub use ml_dsa::{Error, KeyInit, Keypair, Signer, Verifier};
pub type SigningKey = ml_dsa::SigningKey<ml_dsa::MlDsa87>;
pub type VerifyingKey = ml_dsa::VerifyingKey<ml_dsa::MlDsa87>;
pub type Signature = ml_dsa::Signature<ml_dsa::MlDsa87>;

pub const ALGORITHM: &str = "ML-DSA-87";
pub const PUBLIC_KEY_BYTES: usize = 2592;
pub const SIGNATURE_BYTES: usize = 4627;

pub fn verify(public_key: &[u8], message: &[u8], signature: &[u8]) -> Result<(), Error> {
    if public_key.len() != PUBLIC_KEY_BYTES || signature.len() != SIGNATURE_BYTES {
        return Err(Error::new());
    }
    verify_decoded(public_key, message, &Signature::try_from(signature)?)
}

/// Expand the fixed-width FIPS 204 public key only at the point of verification.
pub fn verify_decoded(
    public_key: &[u8],
    message: &[u8],
    signature: &Signature,
) -> Result<(), Error> {
    let key = VerifyingKey::new_from_slice(public_key).map_err(|_| Error::new())?;
    key.verify(message, signature)
}
