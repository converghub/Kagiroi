//! Episode fingerprint helpers for diagnostics verification bundle.

extern crate alloc;

use alloc::string::String;
use core::fmt::Write;

use crate::obs_semantic::{SemanticSnapshotV1, semantic_snapshot_to_json};

pub const EPISODE_FINGERPRINT_VERSION_V1: u32 = 1;
const FNV64_OFFSET_BASIS: u64 = 0xcbf29ce484222325;
const FNV64_PRIME: u64 = 0x100000001b3;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EpisodeFingerprintV1 {
    pub version: u32,
    pub digest64: u64,
    pub semantic_digest64: u64,
    pub redacted_digest64: u64,
}

pub fn fnv1a64(input: &[u8]) -> u64 {
    let mut hash = FNV64_OFFSET_BASIS;
    for &byte in input {
        hash ^= byte as u64;
        hash = hash.wrapping_mul(FNV64_PRIME);
    }
    hash
}

pub fn fingerprint_from_bundle_inputs(
    redacted_snapshot_json: &str,
    semantic_snapshot: &SemanticSnapshotV1,
) -> EpisodeFingerprintV1 {
    let semantic_json = semantic_snapshot_to_json(semantic_snapshot);
    let semantic_digest64 = fnv1a64(semantic_json.as_bytes());
    let redacted_digest64 = fnv1a64(redacted_snapshot_json.as_bytes());

    let mut joined = String::new();
    let _ = write!(
        joined,
        "v{}:{}:{}",
        EPISODE_FINGERPRINT_VERSION_V1, semantic_digest64, redacted_digest64
    );

    EpisodeFingerprintV1 {
        version: EPISODE_FINGERPRINT_VERSION_V1,
        digest64: fnv1a64(joined.as_bytes()),
        semantic_digest64,
        redacted_digest64,
    }
}

pub fn episode_fingerprint_to_json(fingerprint: &EpisodeFingerprintV1) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"version\":{},\"digest64\":{},\"semantic_digest64\":{},\"redacted_digest64\":{}}}",
        fingerprint.version,
        fingerprint.digest64,
        fingerprint.semantic_digest64,
        fingerprint.redacted_digest64,
    );
    out
}
