include!("proc/prelude_api.rs");
#[cfg(not(target_arch = "wasm32"))]
include!("proc/fork_cow.rs");
#[cfg(target_arch = "wasm32")]
fn fork_local_cow(_flags: u64, _child_stack: usize) -> Result<ProcessId> {
    // A browser worker cannot capture the caller's native register/stack pair.
    // InvalidArgument avoids the NotFound path which starts a different image.
    Err(Error::InvalidArgument)
}
#[cfg(target_arch = "wasm32")]
const CLONE_VM: u64 = 0x100;
include!("proc/spawn_ring_client.rs");
include!("proc/job_control.rs");
include!("proc/process_manager.rs");
