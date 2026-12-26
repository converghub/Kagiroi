use sha2::{Digest, Sha256};

pub mod profile;

pub const XCHAN2_VERSION_V1: u16 = 1;
pub const XCHAN2_VERSION_V2: u16 = 2;

pub const XCHAN2_FLAG_SHARED_MEMORY: u32 = 1 << 0;
pub const XCHAN2_FLAG_DOORBELL: u32 = 1 << 1;
pub const XCHAN2_FLAG_WAITSET: u32 = 1 << 2;
pub const XCHAN2_FLAG_LEASE: u32 = 1 << 3;
pub const XCHAN2_FLAG_BACKPRESSURE: u32 = 1 << 4;

pub const XCHAN2_REQUIRED_FLAGS: u32 = XCHAN2_FLAG_SHARED_MEMORY
    | XCHAN2_FLAG_DOORBELL
    | XCHAN2_FLAG_WAITSET
    | XCHAN2_FLAG_LEASE
    | XCHAN2_FLAG_BACKPRESSURE;

#[repr(u16)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XChan2LaneId {
    ProcIpc = 1,
    TelemetryRing = 2,
    LogRing = 3,
    NetSocketV1 = 4,
    SpawnTransport = 5,
    LinuxForward = 6,
    StorageOs = 7,
    GpuService = 8,
    ArtifactStream = 9,
}

impl XChan2LaneId {
    pub const fn as_raw(self) -> u16 {
        self as u16
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ProcIpc => "proc_ipc",
            Self::TelemetryRing => "telemetry_ring",
            Self::LogRing => "log_ring",
            Self::NetSocketV1 => "net_socket_v1",
            Self::SpawnTransport => "spawn_transport",
            Self::LinuxForward => "linux_forward",
            Self::StorageOs => "storageos",
            Self::GpuService => "gpu_service",
            Self::ArtifactStream => "artifact_stream",
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XChan2EndpointV1 {
    pub version: u16,
    pub lane: u16,
    pub flags: u32,
    pub ring_magic: u32,
    pub ring_version: u32,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub doorbell_res_id: u32,
    pub waitset_mask: u64,
    pub lease_res_id: u32,
    pub flow_policy: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XChan2EndpointV2 {
    pub version: u16,
    pub lane: u16,
    pub flags: u32,
    pub ring_magic: u32,
    pub ring_version: u32,
    pub trace_id_hi: u64,
    pub trace_id_lo: u64,
    pub doorbell_res_id: u32,
    pub doorbell_rights: u32,
    pub doorbell_mac: u64,
    pub waitset_mask: u64,
    pub lease_res_id: u32,
    pub flow_policy: u32,
    pub lease_epoch: u64,
    pub lease_expiry_tick: u64,
    pub ring_base_uva: u64,
    pub ring_len: u32,
    pub max_inflight: u32,
    pub descriptor_hash: [u8; 32],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XChan2EndpointV2Input {
    pub lane: XChan2LaneId,
    pub ring_magic: u32,
    pub ring_version: u32,
    pub trace_id: u128,
    pub doorbell_res_id: u32,
    pub doorbell_rights: u32,
    pub doorbell_mac: u64,
    pub waitset_mask: u64,
    pub lease_res_id: u32,
    pub flow_policy: u32,
    pub lease_epoch: u64,
    pub lease_expiry_tick: u64,
    pub ring_base_uva: u64,
    pub ring_len: u32,
    pub max_inflight: u32,
}

impl XChan2EndpointV2 {
    pub const fn new_unsealed(input: XChan2EndpointV2Input) -> Self {
        let XChan2EndpointV2Input {
            lane,
            ring_magic,
            ring_version,
            trace_id,
            doorbell_res_id,
            doorbell_rights,
            doorbell_mac,
            waitset_mask,
            lease_res_id,
            flow_policy,
            lease_epoch,
            lease_expiry_tick,
            ring_base_uva,
            ring_len,
            max_inflight,
        } = input;
        Self {
            version: XCHAN2_VERSION_V2,
            lane: lane.as_raw(),
            flags: XCHAN2_REQUIRED_FLAGS,
            ring_magic,
            ring_version,
            trace_id_hi: (trace_id >> 64) as u64,
            trace_id_lo: trace_id as u64,
            doorbell_res_id,
            doorbell_rights,
            doorbell_mac,
            waitset_mask,
            lease_res_id,
            flow_policy,
            lease_epoch,
            lease_expiry_tick,
            ring_base_uva,
            ring_len,
            max_inflight,
            descriptor_hash: [0; 32],
        }
    }

    pub fn sealed(mut self) -> Self {
        self.descriptor_hash = xchan2_descriptor_hash(&self);
        self
    }

    pub const fn trace_id(self) -> u128 {
        ((self.trace_id_hi as u128) << 64) | self.trace_id_lo as u128
    }

    pub const fn lane_known(self) -> bool {
        matches!(self.lane, 1..=9)
    }
}

impl XChan2EndpointV1 {
    pub const fn new(
        lane: XChan2LaneId,
        ring_magic: u32,
        ring_version: u32,
        trace_id: u128,
        doorbell_res_id: u32,
        waitset_mask: u64,
        lease_res_id: u32,
    ) -> Self {
        Self {
            version: XCHAN2_VERSION_V1,
            lane: lane.as_raw(),
            flags: XCHAN2_REQUIRED_FLAGS,
            ring_magic,
            ring_version,
            trace_id_hi: (trace_id >> 64) as u64,
            trace_id_lo: trace_id as u64,
            doorbell_res_id,
            waitset_mask,
            lease_res_id,
            flow_policy: 0,
        }
    }

    pub const fn trace_id(self) -> u128 {
        ((self.trace_id_hi as u128) << 64) | self.trace_id_lo as u128
    }

    pub const fn lane_known(self) -> bool {
        matches!(self.lane, 1..=9)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XChan2ValidationError {
    WrongVersion,
    UnknownLane,
    MissingRequiredFlag,
    MissingRingIdentity,
    MissingTraceId,
    MissingDoorbell,
    MissingDoorbellAuthority,
    MissingWaitSet,
    MissingLease,
    ExpiredLease,
    MissingRingBounds,
    RingBoundsOverflow,
    DescriptorHashMismatch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XChan2UnifiedFrameV1 {
    pub trace_id: u128,
    pub stream_id: u64,
    pub seq: u64,
    pub payload_digest: [u8; 32],
    pub host_ack_digest: [u8; 32],
    pub host_ack_seen: bool,
    pub guest_cursor_advanced: bool,
    pub drop_record_seen: bool,
    pub lease_epoch: u64,
    pub lease_expiry_tick: u64,
    pub buffer_reclaimed: bool,
    pub control_response_ready: bool,
    pub bulk_transfer_active: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XChan2UnifiedFrameError {
    TraceIdZero,
    StreamIdZero,
    PayloadDigestMissing,
    LeaseEpochMissing,
    SeqGapWithoutDropRecord,
    DuplicateSeqConflict,
    AckWithoutDigest,
    CursorAdvanceBeforeHostAck,
    BufferReuseWithoutReclaim,
    LeaseExpiredDoorbell,
    ControlResponseBlockedByBulkTransfer,
}

pub fn validate_xchan2_unified_frame(
    frame: &XChan2UnifiedFrameV1,
    previous_seq: Option<u64>,
    duplicate_seq_conflict: bool,
    buffer_reused: bool,
    now_tick: u64,
) -> Result<(), XChan2UnifiedFrameError> {
    if frame.trace_id == 0 {
        return Err(XChan2UnifiedFrameError::TraceIdZero);
    }
    if frame.stream_id == 0 {
        return Err(XChan2UnifiedFrameError::StreamIdZero);
    }
    if frame.payload_digest == [0; 32] {
        return Err(XChan2UnifiedFrameError::PayloadDigestMissing);
    }
    if frame.lease_epoch == 0 {
        return Err(XChan2UnifiedFrameError::LeaseEpochMissing);
    }
    if let Some(previous_seq) = previous_seq {
        if frame.seq > previous_seq.saturating_add(1) && !frame.drop_record_seen {
            return Err(XChan2UnifiedFrameError::SeqGapWithoutDropRecord);
        }
    }
    if duplicate_seq_conflict {
        return Err(XChan2UnifiedFrameError::DuplicateSeqConflict);
    }
    if frame.host_ack_seen && frame.host_ack_digest == [0; 32] {
        return Err(XChan2UnifiedFrameError::AckWithoutDigest);
    }
    if frame.guest_cursor_advanced && !frame.host_ack_seen {
        return Err(XChan2UnifiedFrameError::CursorAdvanceBeforeHostAck);
    }
    if buffer_reused && !frame.buffer_reclaimed {
        return Err(XChan2UnifiedFrameError::BufferReuseWithoutReclaim);
    }
    if frame.lease_expiry_tick != 0 && frame.lease_expiry_tick <= now_tick {
        return Err(XChan2UnifiedFrameError::LeaseExpiredDoorbell);
    }
    if frame.control_response_ready && frame.bulk_transfer_active {
        return Err(XChan2UnifiedFrameError::ControlResponseBlockedByBulkTransfer);
    }
    Ok(())
}

pub const fn validate_xchan2_endpoint(
    endpoint: XChan2EndpointV1,
) -> Result<(), XChan2ValidationError> {
    if endpoint.version != XCHAN2_VERSION_V1 {
        return Err(XChan2ValidationError::WrongVersion);
    }
    if !endpoint.lane_known() {
        return Err(XChan2ValidationError::UnknownLane);
    }
    if endpoint.flags & XCHAN2_REQUIRED_FLAGS != XCHAN2_REQUIRED_FLAGS {
        return Err(XChan2ValidationError::MissingRequiredFlag);
    }
    if endpoint.ring_magic == 0 || endpoint.ring_version == 0 {
        return Err(XChan2ValidationError::MissingRingIdentity);
    }
    if endpoint.trace_id() == 0 {
        return Err(XChan2ValidationError::MissingTraceId);
    }
    if endpoint.doorbell_res_id == 0 {
        return Err(XChan2ValidationError::MissingDoorbell);
    }
    if endpoint.waitset_mask == 0 {
        return Err(XChan2ValidationError::MissingWaitSet);
    }
    if endpoint.lease_res_id == 0 {
        return Err(XChan2ValidationError::MissingLease);
    }
    Ok(())
}

pub fn xchan2_descriptor_hash(endpoint: &XChan2EndpointV2) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.xchan2.endpoint.v2");
    hasher.update(endpoint.version.to_le_bytes());
    hasher.update(endpoint.lane.to_le_bytes());
    hasher.update(endpoint.flags.to_le_bytes());
    hasher.update(endpoint.ring_magic.to_le_bytes());
    hasher.update(endpoint.ring_version.to_le_bytes());
    hasher.update(endpoint.trace_id_hi.to_le_bytes());
    hasher.update(endpoint.trace_id_lo.to_le_bytes());
    hasher.update(endpoint.doorbell_res_id.to_le_bytes());
    hasher.update(endpoint.doorbell_rights.to_le_bytes());
    hasher.update(endpoint.doorbell_mac.to_le_bytes());
    hasher.update(endpoint.waitset_mask.to_le_bytes());
    hasher.update(endpoint.lease_res_id.to_le_bytes());
    hasher.update(endpoint.flow_policy.to_le_bytes());
    hasher.update(endpoint.lease_epoch.to_le_bytes());
    hasher.update(endpoint.lease_expiry_tick.to_le_bytes());
    hasher.update(endpoint.ring_base_uva.to_le_bytes());
    hasher.update(endpoint.ring_len.to_le_bytes());
    hasher.update(endpoint.max_inflight.to_le_bytes());
    finalize_digest(hasher)
}

pub fn validate_xchan2_endpoint_v2(
    endpoint: XChan2EndpointV2,
    now_tick: u64,
) -> Result<(), XChan2ValidationError> {
    if endpoint.version != XCHAN2_VERSION_V2 {
        return Err(XChan2ValidationError::WrongVersion);
    }
    if !endpoint.lane_known() {
        return Err(XChan2ValidationError::UnknownLane);
    }
    if endpoint.flags & XCHAN2_REQUIRED_FLAGS != XCHAN2_REQUIRED_FLAGS {
        return Err(XChan2ValidationError::MissingRequiredFlag);
    }
    if endpoint.ring_magic == 0 || endpoint.ring_version == 0 {
        return Err(XChan2ValidationError::MissingRingIdentity);
    }
    if endpoint.trace_id() == 0 {
        return Err(XChan2ValidationError::MissingTraceId);
    }
    if endpoint.doorbell_res_id == 0 {
        return Err(XChan2ValidationError::MissingDoorbell);
    }
    if endpoint.doorbell_rights == 0 || endpoint.doorbell_mac == 0 {
        return Err(XChan2ValidationError::MissingDoorbellAuthority);
    }
    if endpoint.waitset_mask == 0 {
        return Err(XChan2ValidationError::MissingWaitSet);
    }
    if endpoint.lease_res_id == 0 || endpoint.lease_epoch == 0 {
        return Err(XChan2ValidationError::MissingLease);
    }
    if endpoint.lease_expiry_tick != 0 && endpoint.lease_expiry_tick <= now_tick {
        return Err(XChan2ValidationError::ExpiredLease);
    }
    if endpoint.ring_base_uva == 0 || endpoint.ring_len == 0 || endpoint.max_inflight == 0 {
        return Err(XChan2ValidationError::MissingRingBounds);
    }
    if endpoint
        .ring_base_uva
        .checked_add(endpoint.ring_len as u64)
        .is_none()
    {
        return Err(XChan2ValidationError::RingBoundsOverflow);
    }
    if endpoint.descriptor_hash != xchan2_descriptor_hash(&endpoint) {
        return Err(XChan2ValidationError::DescriptorHashMismatch);
    }
    Ok(())
}

fn finalize_digest(hasher: Sha256) -> [u8; 32] {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn valid() -> XChan2EndpointV1 {
        XChan2EndpointV1::new(
            XChan2LaneId::ProcIpc,
            0x5052_4F43,
            1,
            0x1234,
            7,
            abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_LEASE,
            9,
        )
    }

    fn valid_v2() -> XChan2EndpointV2 {
        XChan2EndpointV2::new_unsealed(XChan2EndpointV2Input {
            lane: XChan2LaneId::ProcIpc,
            ring_magic: 0x5052_4F43,
            ring_version: 1,
            trace_id: 0x1234,
            doorbell_res_id: 7,
            doorbell_rights: 0b11,
            doorbell_mac: 0xAA55,
            waitset_mask: abi::waitset::WAITSET_IPC_STOR | abi::waitset::WAITSET_LEASE,
            lease_res_id: 9,
            flow_policy: 0,
            lease_epoch: 3,
            lease_expiry_tick: 100,
            ring_base_uva: 0x4000,
            ring_len: 4096,
            max_inflight: 8,
        })
        .sealed()
    }

    fn valid_unified_frame() -> XChan2UnifiedFrameV1 {
        XChan2UnifiedFrameV1 {
            trace_id: 0x1234,
            stream_id: 7,
            seq: 2,
            payload_digest: [1; 32],
            host_ack_digest: [2; 32],
            host_ack_seen: true,
            guest_cursor_advanced: true,
            drop_record_seen: false,
            lease_epoch: 1,
            lease_expiry_tick: 100,
            buffer_reclaimed: true,
            control_response_ready: false,
            bulk_transfer_active: false,
        }
    }

    #[test]
    fn rejects_zero_trace_id() {
        let mut endpoint = valid();
        endpoint.trace_id_hi = 0;
        endpoint.trace_id_lo = 0;
        assert_eq!(
            validate_xchan2_endpoint(endpoint),
            Err(XChan2ValidationError::MissingTraceId)
        );
    }

    #[test]
    fn rejects_missing_required_components() {
        let mut endpoint = valid();
        endpoint.doorbell_res_id = 0;
        assert_eq!(
            validate_xchan2_endpoint(endpoint),
            Err(XChan2ValidationError::MissingDoorbell)
        );
        endpoint = valid();
        endpoint.waitset_mask = 0;
        assert_eq!(
            validate_xchan2_endpoint(endpoint),
            Err(XChan2ValidationError::MissingWaitSet)
        );
        endpoint = valid();
        endpoint.lease_res_id = 0;
        assert_eq!(
            validate_xchan2_endpoint(endpoint),
            Err(XChan2ValidationError::MissingLease)
        );
    }

    #[test]
    fn validates_v2_descriptor_hash_and_authority() {
        let endpoint = valid_v2();
        assert_eq!(validate_xchan2_endpoint_v2(endpoint, 10), Ok(()));
        assert_ne!(endpoint.descriptor_hash, [0; 32]);
    }

    #[test]
    fn rejects_v2_descriptor_hash_mismatch() {
        let mut endpoint = valid_v2();
        endpoint.max_inflight = 16;
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::DescriptorHashMismatch)
        );
    }

    #[test]
    fn rejects_v2_missing_doorbell_authority_and_expired_lease() {
        let mut endpoint = valid_v2();
        endpoint.doorbell_rights = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingDoorbellAuthority)
        );

        let mut endpoint = valid_v2();
        endpoint.doorbell_mac = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingDoorbellAuthority)
        );

        let mut endpoint = valid_v2();
        endpoint.lease_expiry_tick = 10;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::ExpiredLease)
        );
    }

    #[test]
    fn rejects_v2_missing_ring_waitset_lease_and_bounds() {
        let mut endpoint = valid_v2();
        endpoint.ring_magic = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingRingIdentity)
        );

        let mut endpoint = valid_v2();
        endpoint.waitset_mask = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingWaitSet)
        );

        let mut endpoint = valid_v2();
        endpoint.lease_epoch = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingLease)
        );

        let mut endpoint = valid_v2();
        endpoint.ring_len = 0;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::MissingRingBounds)
        );

        let mut endpoint = valid_v2();
        endpoint.ring_base_uva = u64::MAX - 1;
        endpoint.ring_len = 16;
        endpoint = endpoint.sealed();
        assert_eq!(
            validate_xchan2_endpoint_v2(endpoint, 10),
            Err(XChan2ValidationError::RingBoundsOverflow)
        );
    }

    #[test]
    fn validates_unified_frame_control_and_bulk_evidence_order() {
        let frame = valid_unified_frame();
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Ok(())
        );
    }

    #[test]
    fn rejects_unified_frame_negative_corpus() {
        let mut frame = valid_unified_frame();
        frame.trace_id = 0;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::TraceIdZero)
        );

        let mut frame = valid_unified_frame();
        frame.stream_id = 0;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::StreamIdZero)
        );

        let mut frame = valid_unified_frame();
        frame.payload_digest = [0; 32];
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::PayloadDigestMissing)
        );

        let mut frame = valid_unified_frame();
        frame.lease_epoch = 0;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::LeaseEpochMissing)
        );

        let mut frame = valid_unified_frame();
        frame.seq = 4;
        frame.drop_record_seen = false;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::SeqGapWithoutDropRecord)
        );

        let frame = valid_unified_frame();
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), true, true, 10),
            Err(XChan2UnifiedFrameError::DuplicateSeqConflict)
        );

        let mut frame = valid_unified_frame();
        frame.host_ack_digest = [0; 32];
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::AckWithoutDigest)
        );

        let mut frame = valid_unified_frame();
        frame.host_ack_seen = false;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::CursorAdvanceBeforeHostAck)
        );

        let mut frame = valid_unified_frame();
        frame.buffer_reclaimed = false;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::BufferReuseWithoutReclaim)
        );

        let mut frame = valid_unified_frame();
        frame.lease_expiry_tick = 10;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::LeaseExpiredDoorbell)
        );

        let mut frame = valid_unified_frame();
        frame.control_response_ready = true;
        frame.bulk_transfer_active = true;
        assert_eq!(
            validate_xchan2_unified_frame(&frame, Some(1), false, true, 10),
            Err(XChan2UnifiedFrameError::ControlResponseBlockedByBulkTransfer)
        );
    }
}
