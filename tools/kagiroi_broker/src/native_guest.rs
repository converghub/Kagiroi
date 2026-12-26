//! Guest custody has its own frozen root and signature domains. Reading this
//! root is not admission: the selected workload must also verify its complete
//! projection, OS execution domain, cleanup and terminal evidence.
//!
//! The generic NativeLaunchV1 reader and V4/V5 resources are not broadened.
pub mod containerization_runtime;
pub mod diagnostic;
pub mod failure;
pub mod forward;
pub mod guest_evidence;
pub mod launch;
mod observed_result;
pub mod owner_failure;
pub mod owner_lost;
pub mod owner_success;
pub mod prebound;
pub mod producers;
pub mod qemu_manifest;
pub mod qemu_profile;
pub mod qemu_projection;
pub mod qemu_runtime;
pub mod qemu_stopped;
pub mod recovery;
pub mod resources;
mod retirement;
pub mod terminal;
pub mod workload;

pub(crate) use observed_result::identity_keys as observed_result_keys;
