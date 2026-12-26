//! Algorithms are selected by the already-bound verification key. Producers
//! issue only ML-DSA-87. An Ed25519 key can read a pre-migration record.
use crate::protected_data as data;
use std::io;

pub(crate) enum Key {
    // FIPS 204 pkDecode accepts every rho || t1 of this width. Keep the
    // encoding when checking a next-key binding, which needs no matrix.
    MlDsa(Vec<u8>),
    Legacy(ed25519_dalek::VerifyingKey),
}

fn decode(value: &str, width: usize) -> io::Result<Vec<u8>> {
    if value.len() != width * 2
        || !value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(data::invalid("record_signature_encoding_invalid"));
    }
    hex::decode(value).map_err(io::Error::other)
}

impl Key {
    pub(crate) fn parse(value: &str) -> io::Result<Self> {
        if value.len() == 64 {
            let bytes = decode(value, 32)?;
            let key = ed25519_dalek::VerifyingKey::try_from(bytes.as_slice())
                .map_err(|_| data::invalid("legacy_record_key_invalid"))?;
            if key.is_weak() {
                return Err(data::invalid("legacy_record_key_weak"));
            }
            return Ok(Self::Legacy(key));
        }
        Ok(Self::MlDsa(decode(value, kagiroi_pqc::PUBLIC_KEY_BYTES)?))
    }

    pub(crate) fn algorithm(&self) -> &'static str {
        match self {
            Self::MlDsa(_) => kagiroi_pqc::ALGORITHM,
            Self::Legacy(_) => "ed25519",
        }
    }

    pub(crate) fn verify(
        &self,
        algorithm: &str,
        message: &[u8],
        signature: &str,
    ) -> io::Result<()> {
        if algorithm != self.algorithm() {
            return Err(data::invalid("record_signature_algorithm_mismatch"));
        }
        match self {
            Self::MlDsa(key) => {
                let bytes = decode(signature, kagiroi_pqc::SIGNATURE_BYTES)?;
                let sig = kagiroi_pqc::Signature::try_from(bytes.as_slice())
                    .map_err(|_| data::invalid("record_signature_invalid"))?;
                kagiroi_pqc::verify_decoded(key, message, &sig)
                    .map_err(|_| data::invalid("record_signature_mismatch"))
            }
            Self::Legacy(key) => {
                let bytes = decode(signature, 64)?;
                let sig = ed25519_dalek::Signature::from_slice(&bytes)
                    .map_err(|_| data::invalid("legacy_record_signature_invalid"))?;
                key.verify_strict(message, &sig)
                    .map_err(|_| data::invalid("legacy_record_signature_mismatch"))
            }
        }
    }
}
