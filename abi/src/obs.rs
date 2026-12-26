pub const OBS_ABI_V1: u16 = 1;
pub const OBS_ENVELOPE_FLAG_TRACE_REQUIRED: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceContextV1 {
    pub trace_id: u64,
    pub span_id: u64,
    pub parent_span_id: u64,
}

impl TraceContextV1 {
    #[inline(always)]
    pub const fn has_trace_id(&self) -> bool {
        self.trace_id != 0
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SubjectRefV1 {
    pub kind: u16,
    pub flags: u16,
    pub id_lo: u64,
    pub id_hi: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SemanticRefV1 {
    pub namespace: u16,
    pub code: u16,
    pub version: u16,
    pub flags: u16,
    pub detail_lo: u64,
    pub detail_hi: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct EventEnvelopeV1 {
    pub version: u16,
    pub kind: u16,
    pub flags: u32,
    pub ts_mono_ns: u64,
    pub trace: TraceContextV1,
    pub subject: SubjectRefV1,
    pub semantic: SemanticRefV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventEnvelopeErrorV1 {
    MissingTraceId,
}

impl EventEnvelopeV1 {
    #[inline(always)]
    pub fn new(kind: u16, trace: TraceContextV1) -> Self {
        Self {
            version: OBS_ABI_V1,
            kind,
            flags: OBS_ENVELOPE_FLAG_TRACE_REQUIRED,
            ts_mono_ns: 0,
            trace,
            subject: SubjectRefV1::default(),
            semantic: SemanticRefV1::default(),
        }
    }

    #[inline(always)]
    pub fn with_ts_mono_ns(mut self, ts_mono_ns: u64) -> Self {
        self.ts_mono_ns = ts_mono_ns;
        self
    }

    #[inline(always)]
    pub fn validate(&self) -> Result<(), EventEnvelopeErrorV1> {
        if self.flags & OBS_ENVELOPE_FLAG_TRACE_REQUIRED != 0 && !self.trace.has_trace_id() {
            return Err(EventEnvelopeErrorV1::MissingTraceId);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_envelope_rejects_missing_trace_id() {
        let envelope = EventEnvelopeV1::new(
            7,
            TraceContextV1 {
                trace_id: 0,
                span_id: 11,
                parent_span_id: 0,
            },
        );

        assert_eq!(
            envelope.validate(),
            Err(EventEnvelopeErrorV1::MissingTraceId)
        );
    }
}
