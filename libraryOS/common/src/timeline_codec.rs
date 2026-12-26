//! Minimal timeline codec for verify bundle transport.

extern crate alloc;

use alloc::string::{String, ToString};
use core::fmt::Write;

use crate::verify_bundle::{VerifyBundleV1, verify_bundle_to_json};

pub const TIMELINE_CODEC_VERSION_V1: u32 = 1;
const TIMELINE_PREFIX_V1: &str = "KAGIROI-TL1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRecordV1 {
    pub version: u32,
    pub episode_id: u64,
    pub ts_ms: u64,
    pub trace_id: u64,
    pub fingerprint64: u64,
    pub payload_json: String,
}

pub fn encode_verify_bundle_record_v1(
    episode_id: u64,
    ts_ms: u64,
    bundle: &VerifyBundleV1,
) -> TimelineRecordV1 {
    TimelineRecordV1 {
        version: TIMELINE_CODEC_VERSION_V1,
        episode_id,
        ts_ms,
        trace_id: bundle.envelope.trace.trace_id,
        fingerprint64: bundle.fingerprint.digest64,
        payload_json: verify_bundle_to_json(bundle),
    }
}

pub fn encode_timeline_line_v1(record: &TimelineRecordV1) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{}|{}|{}|{}|{}|{}|{}",
        TIMELINE_PREFIX_V1,
        record.episode_id,
        record.ts_ms,
        record.trace_id,
        record.fingerprint64,
        record.payload_json.len(),
        record.payload_json
    );
    out
}

pub fn decode_timeline_line_v1(line: &str) -> Option<TimelineRecordV1> {
    let line = line.trim_end_matches('\n');
    let mut parts = line.splitn(7, '|');

    if parts.next()? != TIMELINE_PREFIX_V1 {
        return None;
    }

    let episode_id = parts.next()?.parse::<u64>().ok()?;
    let ts_ms = parts.next()?.parse::<u64>().ok()?;
    let trace_id = parts.next()?.parse::<u64>().ok()?;
    let fingerprint64 = parts.next()?.parse::<u64>().ok()?;
    let payload_len = parts.next()?.parse::<usize>().ok()?;
    let payload_json = parts.next()?.to_string();

    if trace_id == 0 {
        return None;
    }

    if payload_json.len() != payload_len {
        return None;
    }

    Some(TimelineRecordV1 {
        version: TIMELINE_CODEC_VERSION_V1,
        episode_id,
        ts_ms,
        trace_id,
        fingerprint64,
        payload_json,
    })
}
