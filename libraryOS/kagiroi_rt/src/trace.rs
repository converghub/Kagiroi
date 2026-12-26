use core::sync::atomic::{AtomicU64, Ordering};

use abi::obs::{EventEnvelopeV1, TraceContextV1};

// trace_id=0 は未設定を意味するため、1 から払い出す。
static TRACE_SEQ: AtomicU64 = AtomicU64::new(1);
// span_id=0 は root 未設定を意味するため、1 から払い出す。
static SPAN_SEQ: AtomicU64 = AtomicU64::new(1);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceContext {
    pub trace_id: u64,
    pub span_id: u64,
    pub parent_span_id: u64,
}

impl TraceContext {
    #[inline(always)]
    pub const fn from_abi(trace: TraceContextV1) -> Self {
        Self {
            trace_id: trace.trace_id,
            span_id: trace.span_id,
            parent_span_id: trace.parent_span_id,
        }
    }

    #[inline(always)]
    pub const fn to_abi(self) -> TraceContextV1 {
        TraceContextV1 {
            trace_id: self.trace_id,
            span_id: self.span_id,
            parent_span_id: self.parent_span_id,
        }
    }

    #[inline(always)]
    pub fn event_envelope(self, kind: u16, ts_mono_ns: u64) -> EventEnvelopeV1 {
        EventEnvelopeV1::new(kind, self.to_abi()).with_ts_mono_ns(ts_mono_ns)
    }
}

#[inline(always)]
pub fn next_trace_id() -> u64 {
    TRACE_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[inline(always)]
pub fn next_span_id() -> u64 {
    SPAN_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[inline(always)]
pub fn root_span() -> TraceContext {
    TraceContext {
        trace_id: next_trace_id(),
        span_id: next_span_id(),
        parent_span_id: 0,
    }
}

#[inline(always)]
pub fn child_span(parent: TraceContext) -> TraceContext {
    TraceContext {
        trace_id: if parent.trace_id == 0 {
            next_trace_id()
        } else {
            parent.trace_id
        },
        span_id: next_span_id(),
        parent_span_id: parent.span_id,
    }
}
