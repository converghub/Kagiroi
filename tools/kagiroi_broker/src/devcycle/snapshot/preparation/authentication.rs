//! One-use signing keys authenticate the allocation sequence. Each statement
//! binds the next public key; the consumed private key is immediately dropped
//! and zeroized. No private key or seed is serialized, logged or projected.
use crate::protected_data as data;
use kagiroi_pqc::{Keypair, Signer as _, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    cell::RefCell,
    io::{self, Read},
};

const DOMAIN: &[u8] = b"Kagiroi.NativeSnapshotCopySignatureV1\0";
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Authentication {
    contract: String,
    signature_algorithm: String,
    sequence: u64,
    verification_key: String,
    next_verification_key: String,
    signature: String,
}
struct State {
    key: Option<SigningKey>,
    sequence: u64,
}
pub(crate) struct CopySigner {
    state: RefCell<State>,
    initial_key: String,
}
fn new_key() -> io::Result<SigningKey> {
    let mut seed = zeroize::Zeroizing::new([0u8; 32]);
    std::fs::File::open("/dev/urandom")?.read_exact(&mut seed[..])?;
    Ok(SigningKey::from_seed((&*seed).into()))
}
pub(crate) fn validate_key(text: &str) -> io::Result<()> {
    crate::record_signature::Key::parse(text).map(|_| ())
}
impl CopySigner {
    pub(crate) fn new() -> io::Result<Self> {
        let key = new_key()?;
        Ok(Self {
            initial_key: hex::encode(key.verifying_key().encode()),
            state: RefCell::new(State {
                key: Some(key),
                sequence: 0,
            }),
        })
    }
    pub(crate) fn verification_key(&self) -> &str {
        &self.initial_key
    }
    pub(crate) fn sign(&self, record: &mut Value) -> io::Result<()> {
        if !record.is_object() || record.get("authentication").is_some() {
            return Err(data::invalid("snapshot_copy_unsigned_record_invalid"));
        }
        let mut state = self
            .state
            .try_borrow_mut()
            .map_err(|_| data::invalid("snapshot_copy_signer_reentered"))?;
        let key = state
            .key
            .take()
            .ok_or_else(|| data::invalid("snapshot_copy_signer_consumed"))?;
        if state.sequence > super::super::tree::MAX_NODES as u64 {
            return Err(data::invalid("snapshot_copy_signature_sequence_limit"));
        }
        let next = new_key()?;
        record["authentication"] = json!({"contract":"NativeSnapshotCopySignatureV1",
            "signature_algorithm":kagiroi_pqc::ALGORITHM,"sequence":state.sequence,
            "verification_key":hex::encode(key.verifying_key().encode()),
            "next_verification_key":hex::encode(next.verifying_key().encode())});
        let mut message = DOMAIN.to_vec();
        message.extend_from_slice(&data::encode(record));
        record["authentication"]["signature"] = json!(hex::encode(key.sign(&message).encode()));
        drop(key);
        state.sequence += 1;
        state.key = Some(next);
        Ok(())
    }
}

thread_local! {
    static VERIFIED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}
/// Signatures this thread has checked (`verify_strict` calls). A diagnostic
/// that lets tests fix how many times a recovery phase verifies the chain.
pub(crate) fn signature_verifications() -> u64 {
    VERIFIED.with(std::cell::Cell::get)
}

pub(crate) fn verify(record: &Value, expected_key: &str, sequence: u64) -> io::Result<String> {
    let authentication: Authentication =
        serde_json::from_value(record["authentication"].clone())
            .map_err(|_| data::invalid("snapshot_copy_authentication_invalid"))?;
    if authentication.contract != "NativeSnapshotCopySignatureV1"
        || authentication.verification_key != expected_key
        || authentication.sequence != sequence
    {
        return Err(data::invalid(
            "snapshot_copy_authentication_binding_invalid",
        ));
    }
    let key = crate::record_signature::Key::parse(expected_key)?;
    let next = crate::record_signature::Key::parse(&authentication.next_verification_key)?;
    if key.algorithm() != next.algorithm() {
        return Err(data::invalid("snapshot_copy_next_algorithm_mismatch"));
    }
    let mut unsigned = record.clone();
    unsigned["authentication"]
        .as_object_mut()
        .ok_or_else(|| data::invalid("snapshot_copy_authentication_invalid"))?
        .remove("signature");
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(&data::encode(&unsigned));
    VERIFIED.with(|count| count.set(count.get() + 1));
    key.verify(
        &authentication.signature_algorithm,
        &message,
        &authentication.signature,
    )
    .map_err(|_| data::invalid("snapshot_copy_signature_mismatch"))?;
    Ok(authentication.next_verification_key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn original_prefix_verifies_but_reordering_replay_and_foreign_roots_do_not() {
        let signer = CopySigner::new().unwrap();
        let root = signer.verification_key().to_owned();
        let mut preparation = json!({"contract":"NativeSnapshotPreparationV1","active":"original"});
        signer.sign(&mut preparation).unwrap();
        let next = verify(&preparation, &root, 0).unwrap();
        let mut allocation = json!({"contract":"NativeSnapshotAllocationV1","inode":42});
        signer.sign(&mut allocation).unwrap();
        let last = verify(&allocation, &next, 1).unwrap();
        assert_ne!(root, next);
        assert_ne!(next, last);
        assert!(verify(&allocation, &root, 0).is_err());
        assert!(verify(&preparation, &next, 1).is_err());
        assert!(verify(&allocation, &next, 2).is_err());
        assert!(
            verify(
                &preparation,
                CopySigner::new().unwrap().verification_key(),
                0
            )
            .is_err()
        );
        // The only remaining secret belongs to the next unused public key;
        // neither of the already-published statements can be signed again.
        assert_eq!(
            hex::encode(
                signer
                    .state
                    .borrow()
                    .key
                    .as_ref()
                    .unwrap()
                    .verifying_key()
                    .encode()
            ),
            last
        );
    }

    #[test]
    fn authenticated_binding_rejects_payload_key_signature_and_schema_changes() {
        let signer = CopySigner::new().unwrap();
        let mut original = json!({"contract":"NativeSnapshotAllocationV1","binding":{"inode":42,"created_unix_ns":100},"preparation":{"digest":"original"}});
        signer.sign(&mut original).unwrap();
        for mutation in [
            "inode",
            "birth",
            "preparation",
            "payload-extra",
            "next-key",
            "algorithm",
            "contract",
            "sequence",
            "signature",
            "missing",
            "extra",
        ] {
            let mut changed = original.clone();
            match mutation {
                "inode" => changed["binding"]["inode"] = json!(43),
                "birth" => changed["binding"]["created_unix_ns"] = json!(101),
                "preparation" => changed["preparation"]["digest"] = json!("foreign"),
                "payload-extra" => changed["foreign"] = json!(true),
                "next-key" => {
                    changed["authentication"]["next_verification_key"] =
                        json!(CopySigner::new().unwrap().verification_key())
                }
                "algorithm" => changed["authentication"]["signature_algorithm"] = json!("none"),
                "contract" => changed["authentication"]["contract"] = json!("NativeLaunchV1"),
                "sequence" => changed["authentication"]["sequence"] = json!(1),
                "signature" => changed["authentication"]["signature"] = json!("00".repeat(64)),
                "missing" => {
                    changed.as_object_mut().unwrap().remove("authentication");
                }
                "extra" => changed["authentication"]["foreign"] = json!(true),
                _ => unreachable!(),
            }
            assert!(
                verify(&changed, signer.verification_key(), 0).is_err(),
                "{mutation}"
            );
        }
    }

    #[test]
    fn exhausted_signer_cannot_restart_or_emit_an_unsigned_allocation() {
        let signer = CopySigner::new().unwrap();
        signer.state.borrow_mut().sequence = super::super::super::tree::MAX_NODES as u64 + 1;
        let mut value = json!({"inode":42});
        assert!(signer.sign(&mut value).is_err());
        assert_eq!(value, json!({"inode":42}));
        assert!(signer.state.borrow().key.is_none());
        signer.state.borrow_mut().sequence = 0;
        assert!(signer.sign(&mut value).is_err());
    }
}
