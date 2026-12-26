use core::fmt::{self, Write};

pub(crate) mod klog2;

pub const TRACE_EVENT_SCHEMA_V1: &str = "kagiroi.trace_event.v1";
pub const TRACE_PROOF_SOURCE_STRUCTURED: &str = "structured_trace_event";
pub const TRACE_PROOF_STATUS_OBSERVED: &str = "observed";

fn write_json_string<W: Write>(out: &mut W, value: &str) -> fmt::Result {
    for ch in value.chars() {
        match ch {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            ch if ch <= '\u{1f}' => write!(out, "\\u{:04x}", ch as u32)?,
            ch => out.write_char(ch)?,
        }
    }
    Ok(())
}
