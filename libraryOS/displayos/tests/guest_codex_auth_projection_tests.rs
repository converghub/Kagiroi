//! Runs the tests of the production files that hold the guest Codex
//! credential and admit its commands. The Kernel and the event ring are out of
//! reach here: the tests bring their own.
#![allow(dead_code)]
extern crate alloc;

#[path = "../src/runtime/tasks/guest_codex_auth_projection.rs"]
mod guest_codex_auth_projection;
#[path = "../src/util/json_cursor.rs"]
mod json_cursor;
#[path = "support/owned_child_cleanup_tests.rs"]
mod owned_child_cleanup;

mod tasks {
    use super::{guest_codex_auth_projection::*, owned_child_cleanup};
    use alloc::{string::String, vec::Vec};
    use ioos::proc as uproc;
    use spin::Mutex;
    include!("../src/runtime/tasks/guest_command_executor.rs");
}

mod util {
    pub(crate) use super::json_cursor;
    pub mod sync {
        pub use spin::Mutex;
    }
}

mod trace {
    pub mod klog2 {
        use abi::klog2::*;
        pub fn emit_guest_command_planned(_: &KlogGuestCommandPlannedV1) -> bool {
            true
        }
        pub fn emit_guest_codex_task_lifecycle(_: &KlogGuestCodexTaskLifecycleV1) -> bool {
            true
        }
        pub fn emit_guest_command_linux_compat_provenance(
            _: &KlogGuestCommandLinuxCompatProvenanceV1,
        ) -> bool {
            true
        }
        pub fn emit_guest_command_output_chunk(_: &KlogGuestCommandOutputChunkV1) -> bool {
            true
        }
        pub fn emit_guest_command_invalidated(_: &KlogGuestCommandInvalidatedV1) -> bool {
            true
        }
        pub fn emit_guest_command_spawned(_: &KlogGuestCommandSpawnedV1) -> bool {
            true
        }
        pub fn emit_guest_command_completed(_: &KlogGuestCommandCompletedV1) -> bool {
            true
        }
        pub fn allow_artifact_stream_completion() {}
        pub fn emit_guest_codex_auth_projection_lifecycle(
            _: &KlogGuestCodexAuthProjectionLifecycleV1,
        ) -> bool {
            true
        }
        pub fn invalidate_guest_command_artifact_stream() {}
    }
}

mod host {
    pub mod syscall {
        use abi::linux_compat_ephemeral::{
            LinuxCompatEphemeralPrivateFileOperationOutcomeV1 as Outcome,
            LinuxCompatEphemeralPrivateFileOwnerAuthorityV1 as Authority,
            LinuxCompatEphemeralPrivateFileOwnerRootV1 as Root,
        };
        pub fn sys_exo_opaque_uart_rx_lease_acquire_v1() -> isize {
            unreachable!()
        }
        pub fn sys_exo_opaque_uart_rx_lease_read_v1(_: u32, _: *mut u8, _: usize) -> isize {
            unreachable!()
        }
        pub fn sys_exo_opaque_uart_rx_lease_release_v1(_: u32) -> isize {
            unreachable!()
        }
        pub fn sys_exo_linux_compat_ephemeral_private_file_publish_v1(
            _: &str,
            _: &[u8],
            _: u64,
            _: Root,
        ) -> Result<Authority, isize> {
            unreachable!()
        }
        pub fn sys_exo_linux_compat_ephemeral_private_file_revoke_v1(
            _: &Authority,
        ) -> Result<Outcome, isize> {
            unreachable!()
        }
        pub fn sys_exo_linux_compat_ephemeral_private_file_unbind_consumer_v1(
            _: &Authority,
            _: u32,
            _: u64,
            _: [u8; 32],
        ) -> Result<Outcome, isize> {
            unreachable!()
        }
    }
}

mod shell {
    pub mod commands {
        pub struct Provenance {
            pub pid: u32,
            pub req_seq: u64,
            pub descriptor: abi::spawn::LinuxCompatReadyV1,
        }
        pub fn codex_linux_compat_provenance() -> Option<Provenance> {
            None
        }
    }
}

mod log {
    pub mod guest_command_output {
        pub fn begin_capture() -> Option<abi::log::LogSinkCapabilityV1> {
            None
        }
        pub fn loss_count() -> u32 {
            0
        }
        pub fn drain_one(_: impl FnMut(&[u8])) -> bool {
            false
        }
    }
}

mod orchestrator {
    pub fn monotonic_ms() -> u64 {
        0
    }
    pub mod spawn {
        use abi::spawn::SpawnResponseV2;
        #[derive(Clone, Copy, PartialEq)]
        pub struct SpawnRequestHandle(u64);
        impl SpawnRequestHandle {
            pub fn trace_id(self) -> u64 {
                self.0
            }
        }
        pub struct Tracked {
            pub handle: SpawnRequestHandle,
            pub response: SpawnResponseV2,
        }
        pub struct Late {
            pub response: SpawnResponseV2,
            pub conflicting_response: Option<SpawnResponseV2>,
        }
        pub enum SpawnTrackedResponsePoll {
            Pending,
            Ready(Tracked),
            Lost,
        }
        pub fn spawn_reserve_tracked_handle() -> SpawnRequestHandle {
            SpawnRequestHandle(1)
        }
        pub fn spawn_enqueue_payload_tracked(
            _: SpawnRequestHandle,
            _: Vec<u8>,
            _: &str,
            _: Option<u64>,
            _: abi::log::LogSinkCapabilityV1,
        ) -> Result<(), ()> {
            Err(())
        }
        pub fn spawn_take_tracked_response(_: SpawnRequestHandle) -> SpawnTrackedResponsePoll {
            SpawnTrackedResponsePoll::Pending
        }
        pub fn spawn_take_tracked_late_response(
            _: SpawnRequestHandle,
            _: impl FnOnce(&Late) -> bool,
        ) -> Option<Late> {
            None
        }
    }
}
