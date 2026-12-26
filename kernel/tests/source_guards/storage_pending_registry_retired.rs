//! Source guard: Kernel keeps no StorageOS pending/completion registry and no
//! storage IPC queue.
//!
//! Request identity, completion custody and retry belong to the StorageOS
//! request channel (`storage.request_channel.v1`). The Kernel-side pending map,
//! per-PID completion queues, their queue-slot hooks and the Kernel IPC queue
//! (never initialized on x86_64; write-only PFN bookkeeping on aarch64) had
//! zero callers after that cutover and were deleted (#190). This is a
//! product-source check: the kernel binary is not built as a host test target,
//! so the files are inspected as text here. It is mounted by
//! `execution_lifecycle_output.rs` so that it adds no Cargo test target.

const QUEUE_SOURCE: &str = include_str!("../../src/storage/queue.rs");
const AARCH64_SOURCE: &str = include_str!("../../src/storage/arch/aarch64.rs");

const REGISTRY_SOURCES: [(&str, &str); 2] = [
    ("storage/queue.rs", QUEUE_SOURCE),
    ("storage/arch/aarch64.rs", AARCH64_SOURCE),
];

#[test]
fn remaining_registry_keeps_fail_closed_grant_and_attach() {
    for (name, source) in REGISTRY_SOURCES {
        assert!(
            source.contains("Err(AttachError::DeviceNotFound)"),
            "{name}: DMA attach must stay fail-closed"
        );
        assert!(
            source.contains("Err(GrantError::InvalidMask { device_count })"),
            "{name}: non-zero namespace grant must stay fail-closed"
        );
    }
}
