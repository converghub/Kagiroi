//! Dedicated capture instance for Guest Codex. Its executor owns the
//! single-flight/reset boundary; hello_world uses a physically distinct sink.
use super::output_capture::OutputCapture;
use abi::log::{LogSinkCapabilityV1, STDOUT_RING_HEADER_BYTES_V2};

static CAPTURE: OutputCapture<{ 256 * 1024 - STDOUT_RING_HEADER_BYTES_V2 }> = OutputCapture::new();

pub(crate) fn begin_capture() -> Option<LogSinkCapabilityV1> {
    CAPTURE.begin_capture()
}
pub(crate) fn loss_count() -> u32 {
    CAPTURE.loss_count()
}
pub(crate) fn drain_one(sink: impl FnMut(&[u8])) -> bool {
    CAPTURE.drain_one(sink)
}
