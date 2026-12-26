pub const XCHAN2_UNIFIED_DATAPLANE_SCHEMA_V1: &str = "kagiroi.xchan2.unified_dataplane.v1";
pub const XCHAN2_DATAPLANE_DESCRIPTOR_VERSION_V1: u16 = 1;
pub const XCHAN2_REQUIRED_FIELDS: [&str; 6] = [
    "trace_id",
    "stream_id",
    "seq",
    "payload_digest",
    "lease_epoch",
    "ring_mask",
];
pub const XCHAN2_REQUIRED_NEGATIVE_CASES: [&str; 8] = [
    "trace_id_zero",
    "seq_gap_without_drop_record",
    "duplicate_seq_conflict",
    "ack_without_digest",
    "cursor_advance_before_host_ack",
    "buffer_reuse_without_reclaim",
    "lease_expired_doorbell",
    "control_response_blocked_by_bulk_transfer",
];

pub const XCHAN2_RING_OWNERSHIP: u32 = 1 << 0;
pub const XCHAN2_RING_MESSAGE: u32 = 1 << 1;
pub const XCHAN2_RING_COMPLETION: u32 = 1 << 2;
pub const XCHAN2_RING_CONTROL: u32 = 1 << 3;
pub const XCHAN2_RING_ALL: u32 =
    XCHAN2_RING_OWNERSHIP | XCHAN2_RING_MESSAGE | XCHAN2_RING_COMPLETION | XCHAN2_RING_CONTROL;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XChan2DataplaneDescriptorV1 {
    pub version: u16,
    pub lane: u16,
    pub ring_mask: u32,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub stream_id: u64,
    pub seq: u64,
    pub payload_digest: [u8; 32],
    pub lease_epoch: u64,
    pub cursor: u64,
    pub flags: u32,
}

impl XChan2DataplaneDescriptorV1 {
    pub const fn trace_id(self) -> u128 {
        ((self.trace_id_hi as u128) << 64) | self.trace_id_lo as u128
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XChan2DataplaneDescriptorError {
    WrongVersion,
    MissingRing,
    MissingTraceId,
    MissingStream,
    MissingPayloadDigest,
    MissingLeaseEpoch,
}

pub fn validate_xchan2_dataplane_descriptor_v1(
    descriptor: &XChan2DataplaneDescriptorV1,
) -> Result<(), XChan2DataplaneDescriptorError> {
    if descriptor.version != XCHAN2_DATAPLANE_DESCRIPTOR_VERSION_V1 {
        return Err(XChan2DataplaneDescriptorError::WrongVersion);
    }
    if descriptor.ring_mask & XCHAN2_RING_ALL != XCHAN2_RING_ALL {
        return Err(XChan2DataplaneDescriptorError::MissingRing);
    }
    if descriptor.trace_id() == 0 {
        return Err(XChan2DataplaneDescriptorError::MissingTraceId);
    }
    if descriptor.stream_id == 0 {
        return Err(XChan2DataplaneDescriptorError::MissingStream);
    }
    if descriptor.payload_digest == [0; 32] {
        return Err(XChan2DataplaneDescriptorError::MissingPayloadDigest);
    }
    if descriptor.lease_epoch == 0 {
        return Err(XChan2DataplaneDescriptorError::MissingLeaseEpoch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid_descriptor() -> XChan2DataplaneDescriptorV1 {
        XChan2DataplaneDescriptorV1 {
            version: XCHAN2_DATAPLANE_DESCRIPTOR_VERSION_V1,
            lane: 9,
            ring_mask: XCHAN2_RING_ALL,
            trace_id_hi: 0,
            trace_id_lo: 7,
            stream_id: 42,
            seq: 1,
            payload_digest: [1; 32],
            lease_epoch: 1,
            cursor: 0,
            flags: 0,
        }
    }

    #[test]
    fn xchan2_dataplane_descriptor_requires_all_rings_and_digest() {
        assert_eq!(
            validate_xchan2_dataplane_descriptor_v1(&valid_descriptor()),
            Ok(())
        );

        let mut descriptor = valid_descriptor();
        descriptor.ring_mask = XCHAN2_RING_MESSAGE;
        assert_eq!(
            validate_xchan2_dataplane_descriptor_v1(&descriptor),
            Err(XChan2DataplaneDescriptorError::MissingRing)
        );

        let mut descriptor = valid_descriptor();
        descriptor.payload_digest = [0; 32];
        assert_eq!(
            validate_xchan2_dataplane_descriptor_v1(&descriptor),
            Err(XChan2DataplaneDescriptorError::MissingPayloadDigest)
        );
    }
}
