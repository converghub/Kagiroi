#![cfg_attr(not(test), no_std)]

/// The optional per-boot guarantee is reported by the running kernel, including
/// when this runtime is newer than that kernel. Invalid metadata is conservative.
#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn aarch64_el0_sha256_available() -> bool {
    aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_SHA256 != 0
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn aarch64_el0_crc32_available() -> bool {
    aarch64_el0_features() & abi::version::EXO_ABI_FEATURE_AARCH64_EL0_CRC32 != 0
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub fn aarch64_el0_features() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    const VALID: u64 = 1 << 63;
    static CACHE: AtomicU64 = AtomicU64::new(0);
    let cached = CACHE.load(Ordering::Relaxed);
    if cached & VALID != 0 {
        return cached & !VALID;
    }
    let mut header = [0u8; 32];
    let result = unsafe {
        sys::raw_syscall6(Syscall6Args::new(
            abi::syscall::SYS_EXO_ABI_QUERY,
            header.as_mut_ptr() as usize,
            header.len(),
            0,
            0,
            0,
            0,
        ))
    };
    // The kernel seals the feature before first userspace. Do not cache a
    // malformed or unavailable query: it can be retried on the next exec.
    let mut bits = 0;
    for (minor, bit) in abi::version::AARCH64_EL0_CPU_FEATURES {
        match dispatch_wait::supported_feature_header(result, &header, minor, bit) {
            Some(true) => bits |= bit,
            Some(false) => {}
            None => return 0,
        }
    }
    CACHE.store(VALID | bits, Ordering::Relaxed);
    bits
}

pub mod ask_again;
pub mod cap;
pub mod dispatch_wait;
pub mod event;
pub mod foreign_boundary;
pub mod initial_image_activation;
pub mod io;
pub mod ipc;
pub mod linux_forward;
pub mod obs;
pub mod permit;
pub mod proc_ipc;
pub mod process;
#[cfg(all(feature = "service-heap", target_pointer_width = "64"))]
pub mod service_heap;
pub mod spawn;
pub mod storage;
pub mod sys;
pub mod task;
pub mod trace;
pub mod wait;
pub mod waitset;
#[cfg(target_arch = "wasm32")]
pub mod wasm_window;
pub mod xchan2;

pub use obs::{OBS_EVENT_VERSION_V1, OBS_KIND_IPC, OBS_KIND_STATUS, OBS_KIND_WAIT, ObsEventV1};
pub use sys::{
    RtResult, STATUS_FLAG_ERROR, STATUS_FLAG_RETRYABLE, Status, Syscall6Args, status_with_ctx,
    syscall1_with_ctx, syscall3_with_ctx, syscall6_with_ctx,
};
pub use task::{Poll, StepErr, StepResult, Task, TaskRuntime, WaitSet, waitset_without_cancel};
pub use trace::{TraceContext, child_span, next_span_id, next_trace_id, root_span};
pub use waitset::{
    WaitMux, WaitMuxError, WaitObject, WaitObjectClassV1, WaitReady, WaitSetCtlOpV1,
};
pub use xchan2::{
    XChan2EndpointV1, XChan2EndpointV2, XChan2LaneId, XChan2ValidationError,
    validate_xchan2_endpoint, validate_xchan2_endpoint_v2, xchan2_descriptor_hash,
};
