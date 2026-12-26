//! Exact request for the process that materializes or reads the desktop owner's
//! private guest cache. Its strict sink receives only the challenge handshake.
extern crate alloc;
use crate::dawn_build::{PYTHON, fixed_python_argv, fixed_python_request};
use crate::spawn_request::SpawnBuildError;
use alloc::vec::Vec;

const HELPER: &str = include_str!("codex_owner_helper.py");
const _: () = assert!(HELPER.is_ascii());

pub fn request(digest: &[u8; 32], neutral: bool) -> Result<Vec<u8>, SpawnBuildError> {
    fixed_python_request(
        digest,
        HELPER,
        "/",
        if neutral { &["neutral"] } else { &[] },
    )
}

pub fn matches(req: &abi::spawn::SpawnRequestRefV2<'_>, digest: &[u8; 32]) -> bool {
    if req.image_bytes() != PYTHON.as_bytes() || req.integrity_hash_bytes() != digest {
        return false;
    }
    let mut argv = req.argv().map(|arg| req.str_slice(arg));
    if !fixed_python_argv(HELPER).all(|frame| argv.next() == Some(frame)) {
        return false;
    }
    let neutral = match (argv.next(), argv.next()) {
        (Some("neutral"), None) => true,
        (None, None) => false,
        _ => return false,
    };
    request(digest, neutral).is_ok_and(|bytes| bytes == req.wire_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_pinned_image_script_operation_and_grants_match() {
        for neutral in [false, true] {
            let digest = [0x37; 32];
            let bytes = request(&digest, neutral).unwrap();
            let parsed = abi::spawn::validate_spawn_request_v2(&bytes).unwrap();
            assert!(matches(&parsed, &digest));
            assert!(!matches(&parsed, &[0; 32]));
            assert!(!crate::dawn_build::matches(&parsed, &digest));
            let mut changed = bytes.clone();
            let pos = changed.windows(7).position(|w| w == b"urandom").unwrap();
            changed[pos] = b'x';
            let changed = abi::spawn::validate_spawn_request_v2(&changed).unwrap();
            assert!(!matches(&changed, &digest));
        }
    }
}
