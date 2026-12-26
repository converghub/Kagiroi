//! Verify bundle composer for redacted + semantic diagnostics payloads.

extern crate alloc;

use alloc::string::String;
use core::fmt::Write;

use abi::obs::{EventEnvelopeErrorV1, EventEnvelopeV1};

use crate::diagnostics::{SystemSnapshotV1, build_semantic_snapshot_v1, snapshot_to_redacted_json};
use crate::episode_fingerprint::{
    EpisodeFingerprintV1, episode_fingerprint_to_json, fingerprint_from_bundle_inputs,
};
use crate::obs_semantic::{SemanticSnapshotV1, semantic_snapshot_to_json};

pub const VERIFY_BUNDLE_VERSION_V1: u32 = 1;

#[derive(Debug, Clone)]
pub struct VerifyBundleV1 {
    pub version: u32,
    pub envelope: EventEnvelopeV1,
    pub redacted_snapshot_json: String,
    pub semantic_snapshot: SemanticSnapshotV1,
    pub fingerprint: EpisodeFingerprintV1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerifyBundleError {
    MissingTraceId,
}

impl From<EventEnvelopeErrorV1> for VerifyBundleError {
    fn from(value: EventEnvelopeErrorV1) -> Self {
        match value {
            EventEnvelopeErrorV1::MissingTraceId => Self::MissingTraceId,
        }
    }
}

pub fn build_verify_bundle_v1(
    snapshot: &SystemSnapshotV1,
    envelope: EventEnvelopeV1,
) -> Result<VerifyBundleV1, VerifyBundleError> {
    envelope.validate()?;
    let redacted_snapshot_json = snapshot_to_redacted_json(snapshot);
    let semantic_snapshot = build_semantic_snapshot_v1(snapshot);
    let fingerprint =
        fingerprint_from_bundle_inputs(redacted_snapshot_json.as_str(), &semantic_snapshot);

    Ok(VerifyBundleV1 {
        version: VERIFY_BUNDLE_VERSION_V1,
        envelope,
        redacted_snapshot_json,
        semantic_snapshot,
        fingerprint,
    })
}

pub fn verify_bundle_to_json(bundle: &VerifyBundleV1) -> String {
    let semantic_json = semantic_snapshot_to_json(&bundle.semantic_snapshot);
    let fingerprint_json = episode_fingerprint_to_json(&bundle.fingerprint);
    let mut out = String::new();

    let _ = write!(
        out,
        "{{\"version\":{},\"trace_id\":{},\"span_id\":{},\"parent_span_id\":{},\"event_kind\":{},\"event_ts_mono_ns\":{},\"redacted_snapshot_json\":\"{}\",\"semantic\":{},\"fingerprint\":{}}}",
        bundle.version,
        bundle.envelope.trace.trace_id,
        bundle.envelope.trace.span_id,
        bundle.envelope.trace.parent_span_id,
        bundle.envelope.kind,
        bundle.envelope.ts_mono_ns,
        escape_json(bundle.redacted_snapshot_json.as_str()),
        semantic_json,
        fingerprint_json
    );
    out
}

fn escape_json(input: &str) -> String {
    let mut out = String::new();
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            _ => out.push(ch),
        }
    }
    out
}
