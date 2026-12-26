//! Bounded, short-lived transfer area for a private browser DisplayOS instance.
//! Only city letters may be signed. KEX inspection never yields a loadable view.
use kagiroi_pqc::{
    KeyInit as _, Keypair as _, PUBLIC_KEY_BYTES, SIGNATURE_BYTES, Signature, SigningKey,
    VerifyingKey,
};
use std::cell::RefCell;

const LETTER_CONTEXT: &[u8] = b"Kagiroi.Dawn.CityLetter.v2";
const MAX_LETTER: usize = 64 * 1024;
const MAX_IMAGE: usize = 32 * 1024 * 1024;
const SEED_BYTES: usize = 32;

thread_local! {
    static TRANSFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn clear(bytes: &mut Vec<u8>) {
    bytes.fill(0);
    bytes.clear();
}

#[unsafe(no_mangle)]
pub extern "C" fn pqc_buffer(size: usize) -> *mut u8 {
    TRANSFER.with_borrow_mut(|bytes| {
        clear(bytes);
        // Reserve the output up front so the input address remains stable
        // even when a short message expands to a full signature.
        if !(SEED_BYTES..=MAX_IMAGE).contains(&size)
            || bytes.try_reserve_exact(size.max(SIGNATURE_BYTES)).is_err()
        {
            return core::ptr::null_mut();
        }
        bytes.resize(size, 0);
        bytes.as_mut_ptr()
    })
}

fn output<const N: usize>(operation: impl FnOnce(&[u8]) -> Option<[u8; N]>) -> usize {
    TRANSFER.with_borrow_mut(|bytes| {
        let result = operation(bytes);
        clear(bytes);
        if let Some(public) = result {
            bytes.extend_from_slice(&public);
            N
        } else {
            0
        }
    })
}

fn verdict(check: impl FnOnce(&[u8]) -> bool) -> u32 {
    TRANSFER.with_borrow_mut(|bytes| {
        let valid = check(bytes);
        clear(bytes);
        u32::from(valid)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pqc_letter_key() -> usize {
    output::<PUBLIC_KEY_BYTES>(|bytes| {
        let seed: &[u8; SEED_BYTES] = bytes.try_into().ok()?;
        let key = SigningKey::from_seed(seed.into());
        Some(key.verifying_key().encode().into())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pqc_letter_sign() -> usize {
    output::<SIGNATURE_BYTES>(|bytes| {
        let (seed, message) = bytes.split_at_checked(SEED_BYTES)?;
        if message.len() > MAX_LETTER {
            return None;
        }
        let seed: &[u8; SEED_BYTES] = seed.try_into().ok()?;
        let key = SigningKey::from_seed(seed.into());
        // FIPS 204 context, not a caller-controlled prefix on a raw signature.
        let signature = key
            .expanded_key()
            .sign_deterministic(message, LETTER_CONTEXT)
            .ok()?;
        Some(signature.encode().into())
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pqc_letter_verify() -> u32 {
    verdict(|bytes| {
        if !(PUBLIC_KEY_BYTES + SIGNATURE_BYTES..=PUBLIC_KEY_BYTES + SIGNATURE_BYTES + MAX_LETTER)
            .contains(&bytes.len())
        {
            return false;
        }
        let (public, rest) = bytes.split_at(PUBLIC_KEY_BYTES);
        let (signature, message) = rest.split_at(SIGNATURE_BYTES);
        let Ok(signature) = Signature::try_from(signature) else {
            return false;
        };
        let Ok(key) = VerifyingKey::new_from_slice(public) else {
            return false;
        };
        key.verify_with_context(message, LETTER_CONTEXT, &signature)
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn pqc_inspect_kex() -> u32 {
    verdict(|bytes| ioos::kex::inspect_development_kex(bytes).is_ok())
}
