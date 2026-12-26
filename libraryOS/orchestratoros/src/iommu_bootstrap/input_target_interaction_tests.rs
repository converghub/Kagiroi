#![cfg(all(test, feature = "mac-graphics-interaction12"))]
#![allow(unsafe_code)]

//! Interaction12 native regression for the actual input_target.rs WindowIo seam.
// The owner registers this module only for interaction12 and gates the existing
// baseline input_target_tests.rs to not(feature = "mac-graphics-interaction12").
// Its ReplayIo::read_record returns w::Record and State omits the new field, so
// that old test module must not be collected under the new feature.
//
// The shared host fixture is reused without copying its chain or any
// stop/final decision/validator. Its values are synthetic native models.
// The importing native harness must provide std for that existing host fixture.
//
// Only I/O is replaced: aligned local pages, modeled authority/incarnation, and
// real common transport/read/ACK/consumed/Final publication primitives. No real
// mapping, syscall, Kernel retirement, GPU, physical clock or acceptance proof.
// The first-frame observer is outside this slice. first_frame_resolved=true
// isolates its already-resolved-missing boundary. The runtime observer remains
// unarmed; its None is retained as missing, never encoded as a zero success.
// These tests neither arm nor reset that process-global observer.
//
// Actual body source: libraryOS/orchestratoros/src/iommu_bootstrap/input_target.rs
// sha256:1289587d1b66fb9ba9f669e8dc03f66fcf84c6c0978d01cb37dfcb88493f5315
// Shared fixture: input_target_interaction_fixture.rs in this folder
// sha256:c950706f8096b52621cb6f6c9f2b1a8fdb1a46e1295d8911faef098598cf4d7a
// libraryOS/common/src/mac_graphics_interaction_transport.rs
// sha256:ed8e5070a9c3f37fb61f7930bb1c86cf13af5c4bac4909630be1981623474c24
// libraryOS/common/src/mac_graphics_interaction_stopped.rs
// sha256:ced2eb618549fb48841814a0437446f6728d5965ef114be4e96a4f42ff573108
// libraryOS/common/src/mac_graphics_interaction_final.rs
// sha256:cadae06040aaa6b1c990cf8f5d6832ce66a7e0735413da9887d27385da93cb3e

use super::*;
use abi::capability::CapToken;
use alloc::{boxed::Box, vec::Vec};
use libos_common::{
    mac_graphics_interaction_final as f,
    mac_graphics_interaction_stopped::InteractionGpuStoppedV1 as Stop,
    mac_graphics_interaction_transport as t,
};

#[allow(dead_code)]
#[path = "input_target_interaction_fixture.rs"]
mod shared_fixture;

#[repr(C, align(4096))]
struct Page([u8; 4096]);

struct ReplayIo {
    data: Box<Page>,
    control: Box<Page>,
    receipt_page: Box<Page>,
    records: Vec<TargetRecord>,
    scope: w::Scope,
    grant: InputLifecycleGrantV1,
    incarnation: u64,
    published: Option<(u64, Digest256)>,
    final_publications: u32,
    fail_final: bool,
}
impl ReplayIo {
    fn new() -> Self {
        let (challenge, records) = shared_fixture::fixture();
        assert_eq!(records.len(), 39);
        let stop_record = records[37];
        assert_eq!((stop_record.sequence, stop_record.length), (38, 1080));
        let stop = Stop::decode(&stop_record.payload[..stop_record.length]).unwrap();
        let parent_record = records[38];
        let parent =
            w::ParentClosed::decode(&parent_record.payload[..parent_record.length]).unwrap();
        let mut io = Self {
            data: Box::new(Page([0; 4096])),
            control: Box::new(Page([0; 4096])),
            receipt_page: Box::new(Page([0; 4096])),
            records,
            scope: stop.physical.scope,
            grant: parent.grant,
            incarnation: stop.physical.gpu.dma.address_incarnation,
            published: None,
            final_publications: 0,
            fail_final: false,
        };
        unsafe {
            t::publish_challenge(io.control.0.as_mut_ptr() as usize, challenge).unwrap();
        }
        // Retain the real cumulative publication/consumption prefix. No raw
        // cursor seed, reset, or fake successful ACK is used for 1..=37.
        for index in 0..37 {
            let record = io.records[index];
            io.publish(record);
            io.acknowledge(record.sequence);
            io.consume(record.sequence);
        }
        io
    }
    fn state() -> Mutex<State> {
        Mutex::new(State {
            phase: Phase::Bound,
            pending: None,
            mapped: 3,
            target: None,
            stopped: None,
            final_receipt_published: false,
            first_frame_resolved: true,
            final_binding: None,
        })
    }
    fn publish(&mut self, record: TargetRecord) {
        let digest = unsafe {
            t::publish_record(
                self.data.0.as_mut_ptr() as usize,
                record.sequence,
                record.kind,
                &record.payload[..record.length],
                self.published,
            )
        }
        .unwrap();
        assert_eq!(digest, record.digest);
        self.published = Some((record.sequence, digest));
    }
    fn publish_original(&mut self, sequence: u64) {
        self.publish(self.records[(sequence - 1) as usize]);
    }
    fn acknowledge(&mut self, sequence: u64) {
        let record = unsafe { t::read_record(self.data.0.as_ptr() as usize, sequence) }
            .unwrap()
            .unwrap();
        unsafe { t::publish_ack(self.control.0.as_mut_ptr() as usize, &record) }.unwrap();
    }
    fn consume(&mut self, sequence: u64) {
        let digest = self
            .published
            .filter(|value| value.0 == sequence)
            .unwrap()
            .1;
        unsafe { t::mark_ack_consumed(self.data.0.as_mut_ptr() as usize, sequence, digest) }
            .unwrap();
    }
    fn corrupt_ack_digest(&mut self) {
        // Only this test's local peer page changes. Keep sequence/publication
        // intact so production read_ack observes the wrong full digest.
        self.control.0[w::CONTROL_ACK_OFFSET + 8] ^= 1;
    }
}
impl WindowIo for ReplayIo {
    fn sequence(&mut self) -> u64 {
        unsafe { sequence(self.data.0.as_ptr() as usize) }
    }
    fn root_authority(
        &mut self,
        _target: Option<&ioos::proc::ProcCap>,
    ) -> libos_common::Result<CapToken> {
        Ok(CapToken {
            res_id: 0xa0000005,
            rights: 1,
            mac: 9,
        })
    }
    fn projected_incarnation(&mut self, _root: CapToken) -> libos_common::Result<u64> {
        Ok(self.incarnation)
    }
    fn read_record(&mut self, sequence: u64) -> Result<Option<TargetRecord>, ()> {
        unsafe { t::read_record(self.data.0.as_ptr() as usize, sequence) }
    }
    fn read_challenge(&mut self) -> Result<Option<w::Scope>, ()> {
        unsafe { w::read_challenge(self.control.0.as_ptr() as usize) }
    }
    fn read_ack(&mut self, sequence: u64) -> Result<Option<(u64, Digest256)>, ()> {
        unsafe { w::read_ack(self.control.0.as_ptr() as usize, sequence) }
    }
    fn read_ack_consumed(&mut self, sequence: u64) -> Result<bool, ()> {
        unsafe { t::read_ack_consumed(self.data.0.as_ptr() as usize, sequence) }
    }
    fn publish_final(&mut self, receipt: FinalReceipt) -> Result<(), ()> {
        self.final_publications += 1;
        if self.fail_final {
            return Err(());
        }
        unsafe { f::publish_once(self.receipt_page.0.as_mut_ptr() as usize, receipt) }
    }
}
fn poll_stop(state: &Mutex<State>, io: &mut ReplayIo) -> libos_common::Result<bool> {
    stop_acked_with(
        state,
        io.scope.grant_generation,
        io.scope.pages_digest,
        w::ExpectedStoppedMode::Virgl,
        io.grant,
        io,
        &diagnostic::Memory::new().attempt(),
    )
}

#[test]
fn original_stop38_parent39_wait_for_consumption_and_publish_final768_once() {
    assert!(
        crate::spawn_server::startup_wait_observation::snapshot().is_none(),
        "native model requires an unarmed observer; never reset live observation state"
    );
    let mut io = ReplayIo::new();
    let state = ReplayIo::state();
    let stopped_digest = io.records[37].digest;
    let parent_digest = io.records[38].digest;
    let grant = io.grant;
    io.publish_original(38);
    assert_eq!(poll_stop(&state, &mut io), Ok(false));
    io.acknowledge(38);
    assert_eq!(poll_stop(&state, &mut io), Ok(false));
    assert_eq!(state.lock().phase, Phase::Bound);
    assert!(state.lock().stopped.is_none());
    io.consume(38);
    assert_eq!(poll_stop(&state, &mut io), Ok(true));
    assert_eq!(state.lock().phase, Phase::StopAcked);
    assert_eq!(
        state.lock().stopped.as_ref().unwrap().full_digest(),
        stopped_digest
    );
    assert_eq!(
        state
            .lock()
            .stopped
            .as_ref()
            .unwrap()
            .payload
            .physical
            .gpu
            .completed_frames,
        12
    );
    assert_eq!(io.final_publications, 0);
    io.publish_original(39);
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    io.acknowledge(39);
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(state.lock().phase, Phase::StopAcked);
    assert_eq!(io.final_publications, 0);
    assert_eq!(
        unsafe { f::read(io.receipt_page.0.as_ptr() as usize) },
        Ok(None)
    );
    io.consume(39);
    assert!(final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(state.lock().phase, Phase::Final);
    assert!(state.lock().final_receipt_published);
    assert_eq!(io.final_publications, 1);
    let receipt = unsafe { f::read(io.receipt_page.0.as_ptr() as usize) }
        .unwrap()
        .unwrap();
    assert_eq!(receipt.parent_digest, parent_digest);
    assert_eq!(receipt.parent.stopped_digest, stopped_digest);
    assert_eq!(
        receipt.orchestrator, None,
        "missing observation stays absent"
    );
    assert_eq!(receipt.encode().len(), 768);
    assert!(libos_common::input_parent_final::Receipt::decode(&receipt.encode()).is_none());
    let frozen = io.receipt_page.0;
    for _ in 0..3 {
        assert!(final_acked_with(
            &state,
            grant,
            &mut io,
            &diagnostic::Memory::new().attempt()
        ));
        assert_eq!(poll_stop(&state, &mut io), Ok(true));
    }
    assert_eq!(io.final_publications, 1);
    assert_eq!(io.receipt_page.0, frozen);
    assert!(io.receipt_page.0[..f::OFFSET].iter().all(|byte| *byte == 0));
    assert!(
        io.receipt_page.0[f::OFFSET + f::BYTES..]
            .iter()
            .all(|byte| *byte == 0)
    );
}

#[test]
fn wrong_full_stop_or_parent_ack_digest_never_publishes_final_or_recovers() {
    for bad_sequence in [38u64, 39] {
        let mut io = ReplayIo::new();
        let state = ReplayIo::state();
        let grant = io.grant;
        io.publish_original(38);
        io.acknowledge(38);
        io.consume(38);
        if bad_sequence == 38 {
            io.corrupt_ack_digest();
            assert!(poll_stop(&state, &mut io).is_err());
        } else {
            assert_eq!(poll_stop(&state, &mut io), Ok(true));
            io.publish_original(39);
            io.acknowledge(39);
            io.consume(39);
            io.corrupt_ack_digest();
            assert!(!final_acked_with(
                &state,
                grant,
                &mut io,
                &diagnostic::Memory::new().attempt()
            ));
        }
        assert_eq!(state.lock().phase, Phase::Unknown);
        // Repairing peer bytes does not revive this failed owner or replay I/O.
        io.corrupt_ack_digest();
        assert!(!final_acked_with(
            &state,
            grant,
            &mut io,
            &diagnostic::Memory::new().attempt()
        ));
        assert!(poll_stop(&state, &mut io).is_err());
        assert_eq!(state.lock().phase, Phase::Unknown);
        assert!(!state.lock().final_receipt_published);
        assert_eq!(io.final_publications, 0);
        assert_eq!(
            unsafe { f::read(io.receipt_page.0.as_ptr() as usize) },
            Ok(None)
        );
    }
}

#[test]
fn legacy_kgsp_rehashed_as_record38_is_rejected_by_actual_selected_decoder() {
    let mut io = ReplayIo::new();
    let state = ReplayIo::state();
    let original = io.records[37];
    let stop = Stop::decode(&original.payload[..original.length]).unwrap();
    let mut physical = stop.physical;
    physical.gpu.completed_frames = 3;
    let old = libos_common::mac_graphics_gpu::GpuStoppedV1 {
        stopped: physical,
        context_id: stop.context_id,
        output_resource: stop.output_resource,
        cleanup_commands: stop.cleanup_commands,
        acknowledged_frame_digest: stop.acknowledged_frame_digest,
        cleanup_terminal: stop.cleanup_terminal,
    };
    assert!(old.valid());
    let bytes = old.encode();
    assert!(libos_common::mac_graphics_gpu::GpuStoppedV1::decode(&bytes).is_some());
    let mut rebound = original;
    rebound.length = bytes.len();
    rebound.payload.fill(0);
    rebound.payload[..bytes.len()].copy_from_slice(&bytes);
    rebound.digest = t::record_digest(38, t::STOPPED, &bytes);
    assert!(
        rebound.encode().is_some(),
        "transport itself has the correct new domain"
    );
    io.publish(rebound);
    io.acknowledge(38);
    io.consume(38);
    assert!(poll_stop(&state, &mut io).is_err());
    assert_eq!(state.lock().phase, Phase::Unknown);
    assert!(state.lock().stopped.is_none());
    assert!(!state.lock().final_receipt_published);
    assert_eq!(io.final_publications, 0);
    assert_eq!(
        unsafe { f::read(io.receipt_page.0.as_ptr() as usize) },
        Ok(None)
    );
}

#[test]
fn parent_diagnostic_keeps_real_stop_pending_error_and_full_digest_on_same_call() {
    for malformed in [false, true] {
        let m = diagnostic::Memory::new();
        let mut io = ReplayIo::new();
        let state = ReplayIo::state();
        let mut stop = io.records[37];
        if malformed {
            stop.payload[0] ^= 1;
            stop.digest = t::record_digest(38, t::STOPPED, &stop.payload[..stop.length]);
        }
        io.publish(stop);
        let a = m.attempt();
        let result = stop_acked_with(
            &state,
            io.scope.grant_generation,
            io.scope.pages_digest,
            w::ExpectedStoppedMode::Virgl,
            io.grant,
            &mut io,
            &a,
        );
        a.finish(result);
        let snapshot = diagnostic::decode(&m.snapshot()).unwrap();
        let row = snapshot.latest.unwrap();
        assert_eq!(row.call(), 1);
        assert_eq!(row.words()[5], io.grant.grantor_pid as u64);
        assert_eq!(row.words()[6], io.grant.target_pid as u64);
        assert_eq!(row.words()[9], io.scope.grant_generation);
        let mut digest = [0; 32];
        for (i, v) in row.words()[18..22].iter().enumerate() {
            digest[i * 8..i * 8 + 8].copy_from_slice(&v.to_le_bytes());
        }
        assert_eq!(digest, stop.digest.0);
        if malformed {
            assert_eq!(result, Err(libos_common::Error::PermissionDenied));
            assert_eq!(state.lock().phase, Phase::Unknown);
            assert_eq!(row.stage(), S::StopDecode);
            assert_eq!(snapshot.first_terminal_owner_error, Some(row));
            assert_eq!(row.words()[22] & diagnostic::STOP_VALIDATED, 0);
        } else {
            assert_eq!(result, Ok(false));
            assert_eq!(state.lock().phase, Phase::Bound);
            assert_eq!(row.stage(), S::StopAck);
            assert!(snapshot.first_terminal_owner_error.is_none());
        }
        assert_eq!(io.final_publications, 0);
    }
}
#[test]
fn parent_diagnostic_final_success_and_failed_publication_remain_sticky_without_replay() {
    for failure in [false, true] {
        let m = diagnostic::Memory::new();
        let mut io = ReplayIo::new();
        let state = ReplayIo::state();
        io.publish_original(38);
        io.acknowledge(38);
        io.consume(38);
        assert_eq!(poll_stop(&state, &mut io), Ok(true));
        io.publish_original(39);
        io.acknowledge(39);
        io.consume(39);
        io.fail_final = failure;
        for iteration in 0..3 {
            let a = m.attempt();
            let returned = final_acked_with(&state, io.grant, &mut io, &a);
            a.finish(Ok(returned));
            assert_eq!(returned, !failure);
            assert_eq!(state.lock().phase, Phase::Final);
            assert_eq!(io.final_publications, 1);
            let snapshot = diagnostic::decode(&m.snapshot()).unwrap();
            let row = snapshot.latest.unwrap();
            assert_eq!(row.present(diagnostic::SEQUENCE), iteration == 0);
            if iteration == 0 {
                assert_eq!(row.words()[10], 39);
            }
            assert_ne!(row.words()[22] & diagnostic::FINAL_OBSERVED, 0);
            assert_eq!(row.words()[22] & diagnostic::FINAL_PUBLISHED != 0, !failure);
            if failure {
                let first = snapshot.first_terminal_owner_error.unwrap();
                assert_eq!(
                    (first.call(), first.error(), first.stage()),
                    (1, 6, S::FinalPublish)
                );
            } else {
                assert!(snapshot.first_terminal_owner_error.is_none());
            }
        }
    }
}
