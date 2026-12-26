use super::*;
use abi::capability::CapToken;
use alloc::{boxed::Box, vec::Vec};

#[repr(align(4096))]
struct Page([u8; 4096]);
fn actual_records() -> Vec<w::Record> {
    let mut input = &include_bytes!("../../tests/fixtures/gtk54-input-target-records.bin")[..];
    let mut records = Vec::new();
    while !input.is_empty() {
        let n = u32::from_le_bytes(input[..4].try_into().unwrap()) as usize;
        records.push(w::Record::decode(&input[4..4 + n]).unwrap());
        input = &input[4 + n..];
    }
    assert_eq!(records.len(), 8);
    records
}
/// Independent CPU schema fixture using the existing common CPU Scope/
/// endpoint template values. It never decodes or slices a KGSP payload.
fn independent_cpu_stopped() -> w::Stopped {
    use abi::{endpoint_dma as d, pci_irq as q};
    let scope = w::Scope {
        target_pid: libos_common::spawn_policy::DISPLAYOS_PID,
        namespace: libos_common::spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
        export_generation: 1,
        nonce: 1,
        domain_epoch: 1,
        grant_generation: 1,
        export_identity: Digest256([1; 32]),
        pages_digest: Digest256([2; 32]),
        commit_digest: Digest256([3; 32]),
        address_root: 4096,
        prior_host_commit: 3,
        prior_record_cursor: 456,
        prior_guest_ack_cursor: 288,
        expected_gpu: libos_common::input_bootstrap_export::CohortBindingV1 {
            binding_resource: 0xf0000023,
            endpoint: 40,
            binding_generation: 1,
            hardware_domain: 3,
            purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
            domain_generation: 1,
        },
    };
    let irq = |i: u32| q::LineObservation {
        version: 1,
        size: 64,
        operation: q::RETIRE_LINE,
        phase: q::RETIRED,
        owner_pid: scope.target_pid,
        intid: 48 + i,
        trigger: 4,
        resource_incarnation: 5 + i as u64,
        address_root: 4096,
        ring_generation: 2,
        delivered: 1,
        lost: 0,
    };
    let dma = |i: u32, irq: q::LineObservation| d::Observation {
        phase: d::DISABLED,
        owner_pid: scope.target_pid,
        dma_resource: 0x40000001 + i,
        mapping_generation: 10 + i as u64,
        binding_resource: 0xf0000002 + i * 2,
        endpoint_resource: 0xf0000003 + i * 2,
        binding_incarnation: 20 + i as u64,
        endpoint_incarnation: 30 + i as u64,
        domain_epoch: 1,
        backend: 1,
        address_root: 4096,
        address_incarnation: 2,
        endpoint: 24 + i * 8,
        namespace: scope.namespace,
        irq_resource: 0x10000000 | irq.intid,
        irq_incarnation: irq.resource_incarnation,
        irq_ring_generation: irq.ring_generation,
    };
    let irqs = [irq(0), irq(1)];
    let gpu_irq = irq(2);
    let gpu_dma = d::Observation {
        binding_resource: scope.expected_gpu.binding_resource,
        endpoint_resource: 0xf0000024,
        binding_incarnation: scope.expected_gpu.binding_generation,
        endpoint: scope.expected_gpu.endpoint,
        ..dma(2, gpu_irq)
    };
    let stopped = w::Stopped {
        scope,
        ready_digest: Digest256([4; 32]),
        input_digest: Digest256([5; 32]),
        dma: [dma(0, irqs[0]), dma(1, irqs[1])],
        irqs,
        unmap_mask: 3,
        reset_mask: 3,
        quiesced_mask: 3,
        binding_digest: Digest256([6; 32]),
        gpu: w::GpuClosedV1 {
            lifecycle_generation: 1,
            completed_frames: 3,
            close_steps: 127,
            unregister_count: 1,
            cpu_unmapped: 1,
            last_frame_digest: Digest256([7; 32]),
            dma: gpu_dma,
            irq: gpu_irq,
        },
    };
    assert!(stopped.valid());
    stopped
}
/// Only mapped-page/root/projection I/O is modeled. No native fixture
/// confers actual Proc, MMIO, DMA, retirement or guest authority.
struct ReplayIo<'a> {
    data: Box<Page>,
    control: Box<Page>,
    scope: w::Scope,
    incarnation: u64,
    binding_digest: Digest256,
    projection_failure: bool,
    unknown_during_projection: Option<&'a Mutex<State>>,
    record_reads: usize,
    ack_reads: usize,
    receipt_page: Box<Page>,
    final_publications: usize,
}
impl ReplayIo<'_> {
    fn new(stop_payload: &[u8]) -> Self {
        let records = actual_records();
        let gpu = libos_common::mac_graphics_gpu::GpuStoppedV1::decode(
            &records[7].payload[..records[7].length],
        )
        .unwrap();
        Self::with_context(stop_payload, &gpu.stopped, Some(&records))
    }
    fn with_context(
        stop_payload: &[u8],
        context: &w::Stopped,
        records: Option<&[w::Record]>,
    ) -> Self {
        let mut io = Self {
            data: Box::new(Page([0; 4096])),
            control: Box::new(Page([0; 4096])),
            scope: context.scope,
            incarnation: context.gpu.dma.address_incarnation,
            binding_digest: context.binding_digest,
            projection_failure: false,
            unknown_during_projection: None,
            record_reads: 0,
            ack_reads: 0,
            receipt_page: Box::new(Page([0; 4096])),
            final_publications: 0,
        };
        let data = io.data.0.as_mut_ptr() as usize;
        let control = io.control.0.as_mut_ptr() as usize;
        let challenge = w::Scope {
            address_root: 0,
            ..io.scope
        };
        unsafe {
            assert!(w::initialize_page(data));
            w::publish_challenge(control, challenge).unwrap();
        }
        let mut prior = None;
        for sequence in 1..8 {
            let raw = records.map(|r| &r[sequence as usize - 1]);
            let kind = raw.map_or(w::RECORD_KINDS[sequence as usize - 1], |r| r.kind);
            let body = raw.map_or(&b"independent-cpu-fixture-prior"[..], |r| {
                &r.payload[..r.length]
            });
            let digest = unsafe { w::publish_record(data, sequence, kind, body, prior) }.unwrap();
            if let Some(r) = raw {
                assert_eq!(digest, r.digest);
            }
            let read = unsafe { w::read_record(data, sequence) }.unwrap().unwrap();
            unsafe {
                w::publish_ack(control, &read).unwrap();
                w::mark_ack_consumed(data, sequence, digest).unwrap();
            }
            prior = Some((sequence, digest));
        }
        unsafe {
            w::publish_record(data, 8, w::STOPPED, stop_payload, prior).unwrap();
        }
        io
    }
    fn original() -> Self {
        let r = actual_records();
        Self::new(&r[7].payload[..r[7].length])
    }
    fn state() -> Mutex<State> {
        Mutex::new(State {
            phase: Phase::Bound,
            pending: None,
            mapped: 3,
            target: None,
            stopped: None,
            final_receipt_published: false,
        })
    }
    fn grant(&self) -> InputLifecycleGrantV1 {
        InputLifecycleGrantV1 {
            version: 1,
            size: 88,
            grantor_pid: libos_common::spawn_policy::ORCHESTRATOROS_PID,
            target_pid: self.scope.target_pid,
            target_namespace: self.scope.namespace,
            request_signal: CapToken {
                res_id: 0xd0000011,
                rights: 2,
                mac: 9,
            },
            completion_read: CapToken {
                res_id: 0xd0000012,
                rights: 1,
                mac: 10,
            },
            binding_set_digest: self.binding_digest,
            ..Default::default()
        }
    }
    fn ack_stop(&mut self, consumed: bool, digest: Option<Digest256>) {
        let data = self.data.0.as_mut_ptr() as usize;
        let control = self.control.0.as_mut_ptr() as usize;
        let mut r = unsafe { w::read_record(data, 8) }.unwrap().unwrap();
        let original = r.digest;
        if let Some(d) = digest {
            r.digest = d;
        }
        unsafe {
            w::publish_ack(control, &r).unwrap();
            if consumed {
                w::mark_ack_consumed(data, 8, original).unwrap();
            }
        }
    }
}
impl WindowIo for ReplayIo<'_> {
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
        if let Some(s) = self.unknown_during_projection {
            s.lock().phase = Phase::Unknown;
        }
        if self.projection_failure {
            Err(libos_common::Error::IOError)
        } else {
            Ok(self.incarnation)
        }
    }
    fn read_record(&mut self, s: u64) -> Result<Option<w::Record>, ()> {
        self.record_reads += 1;
        unsafe { w::read_record(self.data.0.as_ptr() as usize, s) }
    }
    fn read_challenge(&mut self) -> Result<Option<w::Scope>, ()> {
        unsafe { w::read_challenge(self.control.0.as_ptr() as usize) }
    }
    fn read_ack(&mut self, s: u64) -> Result<Option<(u64, Digest256)>, ()> {
        self.ack_reads += 1;
        unsafe { w::read_ack(self.control.0.as_ptr() as usize, s) }
    }
    fn read_ack_consumed(&mut self, s: u64) -> Result<bool, ()> {
        unsafe { w::read_ack_consumed(self.data.0.as_ptr() as usize, s) }
    }
    fn publish_final(
        &mut self,
        receipt: libos_common::input_parent_final::Receipt,
    ) -> Result<(), ()> {
        self.final_publications += 1;
        unsafe {
            libos_common::input_parent_final::publish_once(
                self.receipt_page.0.as_mut_ptr() as usize,
                receipt,
            )
        }
    }
}
fn poll(
    state: &Mutex<State>,
    io: &mut ReplayIo<'_>,
    mode: w::ExpectedStoppedMode,
) -> libos_common::Result<bool> {
    stop_acked_with(
        state,
        io.scope.grant_generation,
        io.scope.pages_digest,
        mode,
        io.grant(),
        io,
        &diagnostic::Memory::new().attempt(),
    )
}
#[test]
fn actual_gpu_stop_passes_parent_only_after_exact_ack_consumption() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    let check = unsafe { w::read_record(io.data.0.as_ptr() as usize, 8) }
        .unwrap()
        .unwrap();
    let decoded =
        w::ValidatedStoppedRecordV1::decode(w::ExpectedStoppedMode::Virgl, &check).unwrap();
    let base = decoded.base();
    let ch = io.read_challenge().unwrap().unwrap();
    assert!(base.scope.same_challenge(&ch));
    assert!(io.grant().canonical());
    assert!(io.grant().matches_target(
        base.scope.target_pid,
        base.scope.namespace,
        base.binding_digest
    ));
    assert_eq!(base.gpu.dma.address_incarnation, io.incarnation);
    assert!(
        base.dma
            .iter()
            .all(|d| d.address_incarnation == io.incarnation),
        "input incarnations {:?}, GPU {}",
        base.dma.map(|d| d.address_incarnation),
        io.incarnation
    );
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(false)
    );
    assert_eq!(state.lock().phase, Phase::Bound);
    io.ack_stop(false, None);
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(false)
    );
    assert_eq!(state.lock().phase, Phase::Bound);
    unsafe {
        w::mark_ack_consumed(
            io.data.0.as_mut_ptr() as usize,
            8,
            actual_records()[7].digest,
        )
        .unwrap();
    }
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(true)
    );
    assert_eq!(state.lock().phase, Phase::StopAcked);
    assert_eq!(
        state.lock().stopped.unwrap().full_digest(),
        actual_records()[7].digest
    );
}
#[test]
fn cpu_factory_is_explicit_and_mode_mismatch_never_falls_back() {
    let r = actual_records();
    let gpu =
        libos_common::mac_graphics_gpu::GpuStoppedV1::decode(&r[7].payload[..r[7].length]).unwrap();
    let cpu = independent_cpu_stopped();
    let cpu_bytes = cpu.encode();
    let mut io = ReplayIo::with_context(&cpu_bytes, &cpu, None);
    let state = ReplayIo::state();
    io.ack_stop(true, None);
    assert!(io.grant().canonical());
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Cpu2d),
        Ok(true)
    );
    let cut_gpu_base = gpu.stopped.encode();
    for (payload, expected) in [
        (&cut_gpu_base[..], w::ExpectedStoppedMode::Virgl),
        (&r[7].payload[..r[7].length], w::ExpectedStoppedMode::Cpu2d),
    ] {
        let mut io = ReplayIo::new(payload);
        let state = ReplayIo::state();
        io.ack_stop(true, None);
        assert_eq!(
            poll(&state, &mut io, expected),
            Err(libos_common::Error::PermissionDenied)
        );
        assert_eq!(state.lock().phase, Phase::Unknown);
        assert_eq!(io.ack_reads, 0);
    }
}
#[test]
fn redigested_malformed_full_gpu_records_are_rejected_before_ack() {
    let records = actual_records();
    let original = &records[7].payload[..records[7].length];
    for case in 0..7 {
        let mut bytes = original.to_vec();
        match case {
            0 => {
                bytes.pop();
            }
            1 => bytes.push(0),
            2 => bytes[0] ^= 1,
            3 => bytes[6..8].copy_from_slice(&912u16.to_le_bytes()),
            4 => bytes[8] = 1,
            5 => bytes[936..940].copy_from_slice(&20u32.to_le_bytes()),
            _ => bytes[944] ^= 1,
        }
        // Real publication computes a fresh digest for the semantic mutation.
        let mut io = ReplayIo::new(&bytes);
        let state = ReplayIo::state();
        io.ack_stop(true, None);
        assert_eq!(
            poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
            Err(libos_common::Error::PermissionDenied),
            "case {case}"
        );
        assert_eq!(state.lock().phase, Phase::Unknown);
        assert_eq!(io.ack_reads, 0);
    }
}
#[test]
fn scope_lease_grant_and_incarnation_checks_precede_ack() {
    let r = actual_records();
    let gpu =
        libos_common::mac_graphics_gpu::GpuStoppedV1::decode(&r[7].payload[..r[7].length]).unwrap();
    for case in 0..5 {
        let mut payload = gpu;
        let mut io = ReplayIo::original();
        if case == 0 {
            payload.stopped.scope.nonce += 1;
            io = ReplayIo::new(&payload.encode());
        }
        if case == 1 {
            io.incarnation += 1;
        }
        let mut generation = io.scope.grant_generation;
        let mut pages = io.scope.pages_digest;
        let mut grant = io.grant();
        if case == 2 {
            generation += 1;
        }
        if case == 3 {
            pages = Digest256([4; 32]);
        }
        if case == 4 {
            grant.binding_set_digest = Digest256([5; 32]);
        }
        io.ack_stop(true, None);
        let state = ReplayIo::state();
        assert_eq!(
            stop_acked_with(
                &state,
                generation,
                pages,
                w::ExpectedStoppedMode::Virgl,
                grant,
                &mut io,
                &diagnostic::Memory::new().attempt()
            ),
            Err(libos_common::Error::PermissionDenied),
            "case {case}"
        );
        assert_eq!(state.lock().phase, Phase::Unknown);
        assert_eq!(io.ack_reads, 0);
    }
}
#[test]
fn base_only_ack_digest_and_lost_unknown_state_never_recover_implicitly() {
    let r = actual_records();
    let gpu =
        libos_common::mac_graphics_gpu::GpuStoppedV1::decode(&r[7].payload[..r[7].length]).unwrap();
    let base_digest = w::record_digest(8, w::STOPPED, &gpu.stopped.encode());
    assert_ne!(base_digest, r[7].digest);
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    io.ack_stop(true, Some(base_digest));
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Err(libos_common::Error::PermissionDenied)
    );
    assert_eq!(state.lock().phase, Phase::Unknown);
    let mut valid = ReplayIo::original();
    valid.ack_stop(true, None);
    assert_eq!(
        poll(&state, &mut valid, w::ExpectedStoppedMode::Virgl),
        Err(libos_common::Error::PermissionDenied)
    );
    assert_eq!(valid.record_reads, 0);
    assert_eq!(state.lock().phase, Phase::Unknown);
}
#[test]
fn projection_pending_keeps_bound_and_interleaved_unknown_is_not_revived() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    io.projection_failure = true;
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Err(libos_common::Error::PermissionDenied)
    );
    assert_eq!(state.lock().phase, Phase::Bound);
    assert_eq!(io.record_reads, 0);
    io.projection_failure = false;
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(false)
    );
    let state = ReplayIo::state();
    let mut io = ReplayIo::original();
    io.ack_stop(true, None);
    io.unknown_during_projection = Some(&state);
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Err(libos_common::Error::PermissionDenied)
    );
    assert_eq!(state.lock().phase, Phase::Unknown);
    assert_eq!(io.record_reads, 0);
}
fn parent(scope: w::Scope, grant: InputLifecycleGrantV1, digest: Digest256) -> w::ParentClosed {
    use abi::eventtx::{EventTxObserveReplyV1, EventTxStatsV1};
    let baseline = EventTxObserveReplyV1 {
        version: 1,
        size: 112,
        capability: grant.completion_read,
        resource_incarnation: 3,
        publication_epoch: 4,
        stats: EventTxStatsV1 {
            version: 1,
            event_id: grant.completion_read.res_id & 0x0fff_ffff,
            owner_pid: grant.grantor_pid,
            target_pid: grant.grantor_pid,
            rate: 1,
            burst: 1,
            tokens: 1,
            active_events: 1,
            ..Default::default()
        },
        ..Default::default()
    };
    w::ParentClosed {
        scope,
        stopped_digest: digest,
        grant,
        baseline,
        completion: EventTxObserveReplyV1 {
            stats: EventTxStatsV1 {
                signals_total: 1,
                ..baseline.stats
            },
            ..baseline
        },
    }
}
#[test]
fn full_digest_survives_parent_closed_and_final_ack_consumption() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    io.ack_stop(true, None);
    let grant = io.grant();
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(true)
    );
    let digest = state.lock().stopped.unwrap().full_digest();
    assert_eq!(digest, actual_records()[7].digest);
    let p = parent(io.scope, grant, digest);
    assert!(p.matches(state.lock().stopped.as_ref().unwrap().base(), digest));
    let data = io.data.0.as_mut_ptr() as usize;
    let peer = io.control.0.as_mut_ptr() as usize;
    let parent_digest =
        unsafe { w::publish_record(data, 9, w::PARENT_CLOSED, &p.encode(), Some((8, digest))) }
            .unwrap();
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(io.final_publications, 0);
    let record = unsafe { w::read_record(data, 9) }.unwrap().unwrap();
    unsafe {
        w::publish_ack(peer, &record).unwrap();
    }
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    unsafe {
        w::mark_ack_consumed(data, 9, parent_digest).unwrap();
    }
    assert!(final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(state.lock().phase, Phase::Final);
    assert_eq!(io.final_publications, 1);
    let frozen = io.receipt_page.0;
    let receipt =
        unsafe { libos_common::input_parent_final::read(io.receipt_page.0.as_ptr() as usize) }
            .unwrap()
            .unwrap();
    assert_eq!(receipt.parent_digest, parent_digest);
    assert_eq!(receipt.parent.stopped_digest, digest);
    assert_eq!(receipt.parent, p);
    assert!(final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(io.final_publications, 1);
    assert_eq!(io.receipt_page.0, frozen);
}

#[test]
fn parent_base_only_digest_is_rejected_even_with_correct_parent_record_and_ack() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    io.ack_stop(true, None);
    let grant = io.grant();
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(true)
    );
    let cached = state.lock().stopped.unwrap();
    let full = cached.full_digest();
    let base = w::record_digest(8, w::STOPPED, &cached.base().encode());
    assert_ne!(full, base);
    let wrong = parent(io.scope, grant, base);
    let data = io.data.0.as_mut_ptr() as usize;
    let peer = io.control.0.as_mut_ptr() as usize;
    let digest =
        unsafe { w::publish_record(data, 9, w::PARENT_CLOSED, &wrong.encode(), Some((8, full))) }
            .unwrap();
    let record = unsafe { w::read_record(data, 9) }.unwrap().unwrap();
    unsafe {
        w::publish_ack(peer, &record).unwrap();
        w::mark_ack_consumed(data, 9, digest).unwrap();
    }
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(state.lock().phase, Phase::Unknown);
}
#[test]
fn shared_full_record_decoder_rejects_original_payload_with_replaced_base_digest() {
    let mut record = actual_records()[7];
    let gpu =
        libos_common::mac_graphics_gpu::GpuStoppedV1::decode(&record.payload[..record.length])
            .unwrap();
    record.digest = w::record_digest(8, w::STOPPED, &gpu.stopped.encode());
    assert!(w::ValidatedStoppedRecordV1::decode(w::ExpectedStoppedMode::Virgl, &record).is_none());
}

#[test]
fn parent_final_tail_is_once_immutable_and_preserves_rpc_normal_create_prefix() {
    use libos_common::input_parent_final as f;
    let io = ReplayIo::original();
    let parent = parent(io.scope, io.grant(), actual_records()[7].digest);
    let receipt = f::Receipt {
        mode: w::ExpectedStoppedMode::Virgl,
        lease_generation: io.scope.grant_generation,
        pages_digest: io.scope.pages_digest,
        parent_digest: w::record_digest(9, w::PARENT_CLOSED, &parent.encode()),
        parent,
    };
    assert!(receipt.valid());
    let mut page = Page([0; 4096]);
    page.0[..f::OFFSET].fill(19);
    page.0[f::OFFSET + f::BYTES..].fill(23);
    let base = page.0.as_mut_ptr() as usize;
    let before = page.0;
    assert_eq!(unsafe { f::read(base) }, Ok(None));
    // A partially copied body without the released marker is not Final.
    page.0[f::OFFSET + 8] = 7;
    assert_eq!(unsafe { f::read(base) }, Ok(None));
    assert_eq!(unsafe { f::publish_once(base, receipt) }, Err(()));
    page.0 = before;
    assert_eq!(unsafe { f::publish_once(base, receipt) }, Ok(()));
    assert_eq!(unsafe { f::read(base) }, Ok(Some(receipt)));
    assert_eq!(page.0[..f::OFFSET], before[..f::OFFSET]);
    assert_eq!(
        page.0[f::OFFSET + f::BYTES..],
        before[f::OFFSET + f::BYTES..]
    );
    let frozen = page.0;
    assert_eq!(unsafe { f::publish_once(base, receipt) }, Err(()));
    assert_eq!(page.0, frozen);
    for at in [0, 8, 12, 16, 20, 24, 40, 72, 104, 664, 672] {
        let mut b = receipt.encode();
        b[at] ^= 1;
        assert!(f::Receipt::decode(&b).is_none(), "offset {at}");
    }
    let mut bad = receipt;
    bad.lease_generation += 1;
    assert!(!bad.valid());
    let mut bad = receipt;
    bad.parent_digest = actual_records()[7].digest;
    assert!(!bad.valid());
    let mut bad = receipt;
    bad.parent.scope.address_root = 0;
    bad.parent_digest = w::record_digest(9, w::PARENT_CLOSED, &bad.parent.encode());
    assert!(w::Scope::decode(&bad.parent.scope.encode()).is_some());
    assert!(!bad.valid());
    assert!(f::Receipt::decode(&bad.encode()).is_none());
}
#[test]
fn failed_parent_final_publication_keeps_final_without_reissuing_effect() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    io.ack_stop(true, None);
    let grant = io.grant();
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(true)
    );
    let full = actual_records()[7].digest;
    let parent = parent(io.scope, grant, full);
    let data = io.data.0.as_mut_ptr() as usize;
    let control = io.control.0.as_mut_ptr() as usize;
    let digest =
        unsafe { w::publish_record(data, 9, w::PARENT_CLOSED, &parent.encode(), Some((8, full))) }
            .unwrap();
    let record = unsafe { w::read_record(data, 9) }.unwrap().unwrap();
    unsafe {
        w::publish_ack(control, &record).unwrap();
        w::mark_ack_consumed(data, 9, digest).unwrap();
    }
    io.receipt_page.0[libos_common::input_parent_final::OFFSET + 9] = 1;
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(state.lock().phase, Phase::Final);
    assert_eq!(io.final_publications, 1);
    assert!(!final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(io.final_publications, 1);
}
/// A target window whose producer page is still empty: nothing was published.
fn silent() -> ReplayIo<'static> {
    let mut io = ReplayIo::original();
    io.data = Box::new(Page([0; 4096]));
    io
}
#[test]
fn a_target_that_published_nothing_retires_without_a_session() {
    let mut io = silent();
    let state = ReplayIo::state();
    let grant = io.grant();
    // The gate that orders a session still reports "not stopped": absence is
    // a separate question and is fixed only by the retirement itself.
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(false)
    );
    assert!(session_absent_with(&state, &mut io));
    assert_eq!(state.lock().phase, Phase::Bound);
    assert_eq!(close_unobserved_with(&state, &mut io), Ok(()));
    assert_eq!(state.lock().phase, Phase::Unobserved);
    // A resumed retirement repeats the same decision without a second effect.
    assert!(session_absent_with(&state, &mut io));
    assert_eq!(close_unobserved_with(&state, &mut io), Ok(()));
    // No final record is awaited and no receipt is published.
    assert!(final_acked_with(
        &state,
        grant,
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    assert_eq!(io.final_publications, 0);
    assert_eq!((io.record_reads, io.ack_reads), (0, 0));
    assert_eq!(state.lock().phase, Phase::Unobserved);
}
#[test]
fn an_open_session_is_never_treated_as_absent() {
    let mut io = ReplayIo::original();
    let state = ReplayIo::state();
    assert!(!session_absent_with(&state, &mut io));
    // The stop record is published but not acknowledged: the parent waits.
    assert_eq!(
        poll(&state, &mut io, w::ExpectedStoppedMode::Virgl),
        Ok(false)
    );
    assert_eq!(state.lock().phase, Phase::Bound);
    for phase in [
        Phase::Prepared,
        Phase::Mapped,
        Phase::StopAcked,
        Phase::Final,
        Phase::Withdrawn,
        Phase::Unknown,
    ] {
        let state = ReplayIo::state();
        state.lock().phase = phase;
        assert!(!session_absent_with(&state, &mut silent()), "{phase:?}");
    }
}
#[test]
fn a_record_published_after_the_absence_check_fails_the_retirement_closed() {
    let state = ReplayIo::state();
    assert!(session_absent_with(&state, &mut silent()));
    // The target opened a session before its stop request was observed.
    let mut io = ReplayIo::original();
    assert_eq!(
        close_unobserved_with(&state, &mut io),
        Err(libos_common::Error::PermissionDenied)
    );
    assert_eq!(state.lock().phase, Phase::Unknown);
    assert!(!session_absent_with(&state, &mut io));
    assert!(!final_acked_with(
        &state,
        io.grant(),
        &mut io,
        &diagnostic::Memory::new().attempt()
    ));
    // Unknown is sticky: a later empty page does not reopen the decision.
    assert_eq!(
        close_unobserved_with(&state, &mut silent()),
        Err(libos_common::Error::PermissionDenied)
    );
}
