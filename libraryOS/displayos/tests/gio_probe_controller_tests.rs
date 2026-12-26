//! Host-only effect fixture for the production GIO controller. No Linux
//! syscall, process, Kernel sink or root liveness is claimed by these mocks.
extern crate alloc;
extern crate self as ioos;
use libos_common::gio_probe as wire;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
const IMAGE: &[u8] = b"\x7fELF bounded probe fixture";
static NOW: AtomicU64 = AtomicU64::new(100);
static KILLS: AtomicUsize = AtomicUsize::new(0);
static QUERIES: AtomicUsize = AtomicUsize::new(0);
static REPLY: AtomicBool = AtomicBool::new(false);
static WRITTEN: AtomicBool = AtomicBool::new(false);
static REAPED: AtomicBool = AtomicBool::new(false);

pub mod elf {
    pub fn read_kernel_rootfs_only_file(_: &str) -> Option<alloc::vec::Vec<u8>> {
        Some(super::IMAGE.to_vec())
    }
}
pub mod proc {
    pub fn wait(_: u32, _: bool) -> Result<Option<i32>, ()> {
        Ok((super::KILLS.load(super::Ordering::SeqCst) > 0
            && !super::REAPED.swap(true, super::Ordering::SeqCst))
        .then_some(137))
    }
    pub fn kill(_: u32) -> Result<(), ()> {
        super::KILLS.fetch_add(1, super::Ordering::SeqCst);
        Ok(())
    }
}
pub mod sched {
    pub fn proc_stats(
        rows: &mut [libos_common::proc::ProcStatEntryV1],
    ) -> Option<(libos_common::proc::ProcStatsSnapshotV1, usize)> {
        let n = super::QUERIES.fetch_add(1, super::Ordering::SeqCst);
        let live = n < 2;
        let count = usize::from(live);
        if live {
            rows[0].pid = 4104;
            rows[0].linux_tgid = 4103;
        }
        Some((
            libos_common::proc::ProcStatsSnapshotV1 {
                version: 1,
                total_slots: 4096,
                active_count: count as u32,
                returned_count: count as u32,
                ..Default::default()
            },
            count,
        ))
    }
}
pub mod log {
    pub mod output_capture {
        pub struct OutputCapture<const N: usize>;
        impl<const N: usize> OutputCapture<N> {
            pub const fn new() -> Self {
                Self
            }
            pub fn begin_capture(&self) -> Option<abi::log::LogSinkCapabilityV1> {
                Some(abi::log::LogSinkCapabilityV1 {
                    version: abi::log::LOG_SINK_CAPABILITY_VERSION_V1,
                    flags: abi::log::LOG_SINK_CAPABILITY_FLAG_STRICT,
                    sink_id: 1,
                    owner_pid: 2,
                    generation: 1,
                    token: abi::capability::CapToken {
                        res_id: abi::log::log_sink_resource_id(1, 1),
                        rights: abi::log::LOG_SINK_CAPABILITY_REQUIRED_RIGHTS,
                        mac: 1,
                    },
                })
            }
            pub fn loss_count(&self) -> u32 {
                0
            }
            pub fn is_empty(&self) -> bool {
                super::super::WRITTEN.load(super::super::Ordering::SeqCst)
            }
            pub fn drain_one(&self, mut sink: impl FnMut(&[u8])) -> bool {
                if super::super::WRITTEN.swap(true, super::super::Ordering::SeqCst) {
                    return false;
                }
                sink(b"raw partial JSON\n");
                true
            }
        }
    }
}
pub mod orchestrator {
    pub fn monotonic_ms() -> u64 {
        super::NOW.load(super::Ordering::SeqCst)
    }
    pub mod spawn {
        use super::super::*;
        #[derive(Clone, Copy)]
        pub struct SpawnRequestHandle(u64);
        impl SpawnRequestHandle {
            pub fn trace_id(self) -> u64 {
                self.0
            }
        }
        pub struct Reply {
            pub handle: SpawnRequestHandle,
            pub response: abi::spawn::SpawnResponseV2,
            pub gio_probe_identity: Option<wire::SpawnIdentityV1>,
        }
        pub enum SpawnTrackedResponsePoll {
            Pending,
            Ready(Reply),
            Lost,
        }
        pub struct Late {
            pub response: abi::spawn::SpawnResponseV2,
            pub conflicting_response: Option<abi::spawn::SpawnResponseV2>,
        }
        pub fn spawn_reserve_tracked_handle() -> SpawnRequestHandle {
            SpawnRequestHandle(abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 7)
        }
        pub fn spawn_enqueue_payload_tracked(
            h: SpawnRequestHandle,
            bytes: Vec<u8>,
            source: &'static str,
            deadline: Option<u64>,
            _: abi::log::LogSinkCapabilityV1,
        ) -> Result<(), ()> {
            assert_eq!(source, wire::SOURCE);
            assert!(abi::spawn::spawn_trace_requires_stdout_sink_binding(h.0));
            assert_eq!(deadline, Some(120000));
            let req = abi::spawn::validate_spawn_request_v3(&bytes).unwrap();
            assert_eq!(
                req.argv().map(|a| req.str_slice(a)).collect::<Vec<_>>(),
                [wire::ENTRY_PATH, "--address", wire::BUS_ADDRESS]
            );
            Ok(())
        }
        pub fn spawn_take_tracked_response(h: SpawnRequestHandle) -> SpawnTrackedResponsePoll {
            if REPLY.swap(true, Ordering::SeqCst) {
                return SpawnTrackedResponsePoll::Pending;
            }
            SpawnTrackedResponsePoll::Ready(Reply {
                handle: h,
                response: abi::spawn::SpawnResponseV2 {
                    req_seq: 9,
                    status: 0,
                    reason: 0,
                    pid: 4103,
                    cap_count: 0,
                },
                gio_probe_identity: Some(wire::SpawnIdentityV1 {
                    request_seq: 9,
                    request_trace: h.0,
                    pid: 4103,
                    pid_generation: 1,
                    transaction_generation: 2,
                    mirror_generation: 3,
                    address_root: 0x5000,
                    address_space_incarnation: 4,
                    address_revision: 5,
                    main_load_bias: 0x330000000,
                    main_entry: 0x330001000,
                    interpreter_load_bias: 0x340000000,
                    dispatch_entry: 0x340001000,
                    image_digest: wire::digest(IMAGE),
                    load_snapshot_digest: [5; 32],
                    admitted_receipt_digest: [6; 32],
                }),
            })
        }
        pub fn spawn_take_tracked_late_response(
            _: SpawnRequestHandle,
            _: impl FnOnce(&Late) -> bool,
        ) -> Option<Late> {
            None
        }
    }
}
#[path = "../src/runtime/tasks/gio_probe.rs"]
mod controller;
#[path = "../src/runtime/tasks/gio_probe_contract.rs"]
mod gio_probe_contract;
#[allow(
    dead_code,
    reason = "host ring fixtures never register a real Kernel sink"
)]
#[path = "../src/log/output_capture.rs"]
mod real_capture;
#[test]
fn controller_keeps_early_identity_and_rechecks_producers_before_actual_closed_terminal() {
    let seed = wire::SpecSeedV1 {
        scope_digest: [1; 32],
        rootfs_digest: [2; 32],
        image_digest: wire::digest(IMAGE),
        layout_digest: [4; 32],
        observer_link_vaddr: 0x4000,
        observer_bytes: 97304,
        observer_schema: 2,
    };
    assert!(controller::start_seed(seed));
    assert!(!controller::start_seed(seed));
    controller::tick(100);
    let accepted = controller::accepted().unwrap();
    assert_eq!(accepted.spec.start_ms, 100);
    assert_eq!(accepted.spec.seed(), seed);
    assert!(controller::record_meta().is_none());
    let bytes = accepted.encode().unwrap();
    let ack = wire::SnapshotReleasedV1 {
        scope_digest: seed.scope_digest,
        record_digest: wire::digest(&bytes),
        sequence: 0,
        snapshot_digest: [9; 32],
        snapshot_available: false,
    };
    assert!(!controller::release_snapshot(ack)); // Accepted cannot satisfy the StopReady-only API.
    assert!(!controller::release_reserved(wire::SnapshotReleasedV1 {
        sequence: 1,
        ..ack
    }));
    assert!(controller::release_reserved(ack));
    assert!(!controller::release_reserved(ack));
    controller::tick(101);
    assert_eq!(KILLS.load(Ordering::SeqCst), 1);
    controller::tick(102);
    assert!(controller::record_meta().is_none());
    controller::tick(352);
    assert!(controller::record_meta().is_none()); // second complete snapshot still has worker
    controller::tick(602);
    controller::tick(603);
    assert_eq!(KILLS.load(Ordering::SeqCst), 1);
    assert!(controller::record_meta_for(1).is_none());
    let (sequence, count, hash, kind) = controller::record_meta_for(2).unwrap();
    assert_eq!(
        controller::record_meta(),
        Some((sequence, count, hash, kind))
    );
    assert_eq!((sequence, kind), (2, wire::RecordKind::Terminal));
    let mut joined = Vec::new();
    for i in 0..count {
        joined.extend_from_slice(&controller::chunk(sequence, i).unwrap().payload);
    }
    assert_eq!(wire::digest(&joined), hash);
    let terminal = wire::RecordV1::decode(&joined).unwrap();
    assert!(terminal.capture_closed());
    assert_eq!(terminal.exit_status, 137);
    assert_eq!(terminal.reap_status, 137);
    assert_eq!(terminal.reserve_record_digest, ack.record_digest);
    assert_eq!(terminal.stdout, b"raw partial JSON\n");
    assert_eq!(controller::accepted().unwrap().encode().unwrap(), bytes);
    assert_eq!(controller::spec(), Some(accepted.spec));
}
