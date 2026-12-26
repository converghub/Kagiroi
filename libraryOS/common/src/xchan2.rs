//! xchan2 descriptor helpers.
//!
//! The descriptor is a compact evidence surface for transports that already use
//! shared memory rings. It does not replace the wire formats; it proves the
//! common requirements: trace_id, doorbell, WaitSet, lease, and backpressure.

pub mod registry;

pub use kagiroi_rt::xchan2::{
    XCHAN2_FLAG_BACKPRESSURE, XCHAN2_FLAG_DOORBELL, XCHAN2_FLAG_LEASE, XCHAN2_FLAG_SHARED_MEMORY,
    XCHAN2_FLAG_WAITSET, XCHAN2_REQUIRED_FLAGS, XCHAN2_VERSION_V1, XCHAN2_VERSION_V2,
    XChan2EndpointV1, XChan2EndpointV2, XChan2EndpointV2Input, XChan2LaneId,
    XChan2UnifiedFrameError, XChan2UnifiedFrameV1, XChan2ValidationError, validate_xchan2_endpoint,
    validate_xchan2_endpoint_v2, validate_xchan2_unified_frame, xchan2_descriptor_hash,
};

use abi::waitset::{WAITSET_IPC_STOR, WAITSET_LEASE};

pub const XCHAN2_LINUX_FORWARD_MAGIC: u32 = 0x3244_5746; // "FWD2"

pub const fn xchan2_waitset_mask() -> u64 {
    WAITSET_IPC_STOR | WAITSET_LEASE
}

pub const fn proc_ipc_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::ProcIpc,
        abi::proc_ipc::PROC_IPC_MAGIC,
        abi::proc_ipc::PROC_IPC_VERSION_V1,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn telemetry_ring_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::TelemetryRing,
        crate::telemetry_ring::TELEMETRY_RING_MAGIC,
        crate::telemetry_ring::TELEMETRY_RING_VERSION_V2,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn log_ring_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::LogRing,
        crate::log_ring::LOG_RING_MAGIC,
        crate::log_ring::LOG_RING_VERSION as u32,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn net_socket_v1_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::NetSocketV1,
        abi::net::NET_SOCK_RING_MAGIC,
        abi::net::NET_SOCK_RING_VERSION_V1,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct XChan2EndpointV2Binding {
    pub trace_id: u128,
    pub doorbell_res_id: u32,
    pub doorbell_rights: u32,
    pub doorbell_mac: u64,
    pub lease_res_id: u32,
    pub lease_epoch: u64,
    pub lease_expiry_tick: u64,
    pub ring_base_uva: u64,
    pub ring_len: u32,
    pub max_inflight: u32,
}

pub fn net_socket_v1_endpoint_v2(input: XChan2EndpointV2Binding) -> XChan2EndpointV2 {
    XChan2EndpointV2::new_unsealed(XChan2EndpointV2Input {
        lane: XChan2LaneId::NetSocketV1,
        ring_magic: abi::net::NET_SOCK_RING_MAGIC,
        ring_version: abi::net::NET_SOCK_RING_VERSION_V1,
        trace_id: input.trace_id,
        doorbell_res_id: input.doorbell_res_id,
        doorbell_rights: input.doorbell_rights,
        doorbell_mac: input.doorbell_mac,
        waitset_mask: xchan2_waitset_mask(),
        lease_res_id: input.lease_res_id,
        flow_policy: 0,
        lease_epoch: input.lease_epoch,
        lease_expiry_tick: input.lease_expiry_tick,
        ring_base_uva: input.ring_base_uva,
        ring_len: input.ring_len,
        max_inflight: input.max_inflight,
    })
    .sealed()
}

pub const fn spawn_transport_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::SpawnTransport,
        abi::spawn::SPAWN_RING_MAGIC,
        abi::spawn::SPAWN_RING_VERSION_V2,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn linux_forward_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::LinuxForward,
        XCHAN2_LINUX_FORWARD_MAGIC,
        abi::linux_forward::LINUX_FORWARD_ABI_VERSION as u32,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn storageos_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::StorageOs,
        abi::storage::STORAGE_QUEUE_MAGIC,
        abi::storage::STORAGE_QUEUE_VERSION,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn gpu_service_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::GpuService,
        abi::gsp_v1::GSP_V1_MAGIC,
        abi::gsp_v1::GSP_V1_VER_MAJOR as u32,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub const fn artifact_stream_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> XChan2EndpointV1 {
    XChan2EndpointV1::new(
        XChan2LaneId::ArtifactStream,
        abi::klog2::KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        abi::klog2::KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        trace_id,
        doorbell_res_id,
        xchan2_waitset_mask(),
        lease_res_id,
    )
}

pub fn artifact_stream_endpoint_v2(input: XChan2EndpointV2Binding) -> XChan2EndpointV2 {
    XChan2EndpointV2::new_unsealed(XChan2EndpointV2Input {
        lane: XChan2LaneId::ArtifactStream,
        ring_magic: abi::klog2::KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        ring_version: abi::klog2::KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        trace_id: input.trace_id,
        doorbell_res_id: input.doorbell_res_id,
        doorbell_rights: input.doorbell_rights,
        doorbell_mac: input.doorbell_mac,
        waitset_mask: xchan2_waitset_mask(),
        lease_res_id: input.lease_res_id,
        flow_policy: 0,
        lease_epoch: input.lease_epoch,
        lease_expiry_tick: input.lease_expiry_tick,
        ring_base_uva: input.ring_base_uva,
        ring_len: input.ring_len,
        max_inflight: input.max_inflight,
    })
    .sealed()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_v2_binding(doorbell_rights: u32, ring_base_uva: u64) -> XChan2EndpointV2Binding {
        XChan2EndpointV2Binding {
            trace_id: 0x55aa,
            doorbell_res_id: 7,
            doorbell_rights,
            doorbell_mac: 0xAA55,
            lease_res_id: 9,
            lease_epoch: 1,
            lease_expiry_tick: 0,
            ring_base_uva,
            ring_len: 8192,
            max_inflight: 8,
        }
    }

    #[test]
    fn net_socket_v1_endpoint_v2_validates_authority_and_bounds() {
        let endpoint = net_socket_v1_endpoint_v2(test_v2_binding(0b11, 0x1000));
        assert_eq!(validate_xchan2_endpoint_v2(endpoint, 1), Ok(()));
        assert_ne!(endpoint.descriptor_hash, [0; 32]);

        let missing_authority = net_socket_v1_endpoint_v2(test_v2_binding(0, 0x1000));
        assert_eq!(
            validate_xchan2_endpoint_v2(missing_authority, 1),
            Err(XChan2ValidationError::MissingDoorbellAuthority)
        );

        let missing_bounds = net_socket_v1_endpoint_v2(test_v2_binding(0b11, 0));
        assert_eq!(
            validate_xchan2_endpoint_v2(missing_bounds, 1),
            Err(XChan2ValidationError::MissingRingBounds)
        );
    }

    #[test]
    fn artifact_stream_endpoint_v2_validates_authority_and_bounds() {
        let endpoint = artifact_stream_endpoint_v2(test_v2_binding(0b11, 0x1000));
        assert_eq!(endpoint.lane, XChan2LaneId::ArtifactStream.as_raw());
        assert_eq!(
            endpoint.ring_magic,
            abi::klog2::KLOG2_ARTIFACT_STREAM_RING_MAGIC
        );
        assert_eq!(validate_xchan2_endpoint_v2(endpoint, 1), Ok(()));

        let missing_bounds = artifact_stream_endpoint_v2(test_v2_binding(0b11, 0));
        assert_eq!(
            validate_xchan2_endpoint_v2(missing_bounds, 1),
            Err(XChan2ValidationError::MissingRingBounds)
        );
    }
}
