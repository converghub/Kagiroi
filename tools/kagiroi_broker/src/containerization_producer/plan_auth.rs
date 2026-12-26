//! A separate one-use key binds the original post-child producer decision.
//! Its public key belongs to signed V5 resources; the private key never
//! enters an artifact, environment or inherited descriptor.
use crate::protected_data as data;
use kagiroi_pqc::{Keypair, Signer as _, SigningKey};
use serde_json::{Value, json};
use std::{
    fs::File,
    io::{self, Read},
};

const DOMAIN: &[u8] = b"Kagiroi.NativeContainerizationProducerPlanV1\0";

pub(crate) struct Signer {
    key: Option<SigningKey>,
    verification_key: String,
}
impl Signer {
    pub(crate) fn new() -> io::Result<Self> {
        let mut seed = zeroize::Zeroizing::new([0u8; 32]);
        File::open("/dev/urandom")?.read_exact(&mut seed[..])?;
        let key = SigningKey::from_seed((&*seed).into());
        Ok(Self {
            verification_key: hex::encode(key.verifying_key().encode()),
            key: Some(key),
        })
    }

    pub(crate) fn verification_key(&self) -> &str {
        &self.verification_key
    }

    pub(crate) fn seal(&mut self, expected_key: &str, unsigned: &Value) -> io::Result<Vec<u8>> {
        // Even an invalid signing attempt consumes this original key. Re-entry
        // uses its stored signature; it never generates another decision.
        let key = self
            .key
            .take()
            .ok_or_else(|| data::invalid("containerization_plan_key_consumed"))?;
        if expected_key != self.verification_key
            || unsigned["signature_algorithm"] != kagiroi_pqc::ALGORITHM
            || unsigned.get("signature").is_some()
        {
            return Err(data::invalid("containerization_plan_signing_scope_invalid"));
        }
        let mut message = DOMAIN.to_vec();
        message.extend_from_slice(&data::encode(unsigned));
        let mut value = unsigned.clone();
        value["signature"] = json!(hex::encode(key.sign(&message).encode()));
        // SigningKey zeroizes on drop under the workspace's existing feature.
        let bytes = data::encode(&value);
        verify(expected_key, &value)?;
        Ok(bytes)
    }
}

pub(super) fn validate_key(text: &str) -> io::Result<()> {
    crate::record_signature::Key::parse(text).map(|_| ())
}

pub(super) fn verify(expected_key: &str, value: &Value) -> io::Result<()> {
    let key = crate::record_signature::Key::parse(expected_key)?;
    let signature = value["signature"]
        .as_str()
        .ok_or_else(|| data::invalid("containerization_plan_signature_invalid"))?;
    let mut unsigned = value.clone();
    unsigned
        .as_object_mut()
        .ok_or_else(|| data::invalid("containerization_plan_record_invalid"))?
        .remove("signature");
    let mut message = DOMAIN.to_vec();
    message.extend_from_slice(&data::encode(&unsigned));
    key.verify(
        value["signature_algorithm"].as_str().unwrap_or(""),
        &message,
        signature,
    )
    .map_err(|_| data::invalid("containerization_plan_signature_mismatch"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unsigned() -> Value {
        json!({"signature_algorithm":kagiroi_pqc::ALGORITHM,"binding":{"kind":"swift_runner","source":"a","owner":"b","reservation":"c"},
            "assets":{"identity":"original","digest":"old"},"records":{"result":"original wait projection"},"receipt":"old"})
    }

    #[test]
    fn the_plan_key_is_one_use_and_cannot_be_replaced_to_resign_a_decision() {
        let mut signer = Signer::new().unwrap();
        let original_key = signer.verification_key().to_owned();
        let bytes = signer.seal(&original_key, &unsigned()).unwrap();
        let plan = data::unique_json(&bytes).unwrap();
        verify(&original_key, &plan).unwrap();
        assert!(signer.seal(&original_key, &unsigned()).is_err());
        let mut replacement = Signer::new().unwrap();
        assert!(replacement.seal(&original_key, &unsigned()).is_err());
        let replacement_key = replacement.verification_key().to_owned();
        assert!(replacement.seal(&replacement_key, &unsigned()).is_err());
        assert!(verify(&replacement_key, &plan).is_err());
    }

    #[test]
    fn coordinated_asset_plan_receipt_and_owner_changes_do_not_reuse_the_signature() {
        let mut signer = Signer::new().unwrap();
        let key = signer.verification_key().to_owned();
        let plan = data::unique_json(&signer.seal(&key, &unsigned()).unwrap()).unwrap();
        for change in [
            "asset-plus-receipt",
            "owner",
            "kind",
            "source",
            "reservation",
            "wait",
        ] {
            let mut changed = plan.clone();
            match change {
                "asset-plus-receipt" => {
                    changed["assets"] = json!({"identity":"new","digest":"new"});
                    changed["receipt"] = json!("new");
                }
                "owner" => changed["binding"]["owner"] = json!("other"),
                "kind" => changed["binding"]["kind"] = json!("input_workload"),
                "source" => changed["binding"]["source"] = json!("other"),
                "reservation" => changed["binding"]["reservation"] = json!("other"),
                "wait" => changed["records"]["result"] = json!("new wait projection"),
                _ => unreachable!(),
            }
            assert!(verify(&key, &changed).is_err(), "{change}");
        }
    }

    #[test]
    fn a_signature_from_the_launch_domain_does_not_authorize_a_plan() {
        let key = SigningKey::from_seed((&[3; 32]).into());
        let public = hex::encode(key.verifying_key().encode());
        let mut value = unsigned();
        let mut message = b"Kagiroi.NativeLaunchV1\0".to_vec();
        message.extend_from_slice(&data::encode(&value));
        value["signature"] = json!(hex::encode(key.sign(&message).encode()));
        assert!(verify(&public, &value).is_err());
    }
}
