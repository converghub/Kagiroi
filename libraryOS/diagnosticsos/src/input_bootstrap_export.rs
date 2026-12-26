//! Independent input bootstrap producer. All copied fields remain data;
//! Native start requires the process's actual Kernel-sealed BootInfo grant.
extern crate alloc;
use abi::{initial_image_export::InitialImageExportBootGrantV1 as Grant, klog2 as k};
#[cfg(all(target_arch = "aarch64", not(test)))]
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};
#[cfg(not(feature = "mac-graphics-interaction12"))]
use libos_common::input_target_window as target;
#[cfg(feature = "mac-graphics-interaction12")]
use libos_common::mac_graphics_interaction_transport as target;
use libos_common::{
    artifact_stream as a, input_bootstrap_export as wire,
    trace::klog2::{KlogAlignedBuffer, KlogClock, KlogRawEventInput, KlogRing},
};
#[cfg(feature = "mac-graphics-interaction12")]
use libos_common::{
    control_retirement_probe as retire, control_retirement_transport as retirement,
};
#[cfg(feature = "gio-proxy-diagnostic")]
#[path = "input_bootstrap_export/gio_transport.rs"]
mod gio_transport;

const PAGE: usize = 4096;
const CHUNK: usize = k::KLOG2_DEFAULT_CHUNK_SIZE as usize;
const READY_SERVICE_STEPS: usize = 8;
#[cfg(feature = "gtk-cold-search119")]
fn cold_run_with(
    read: impl FnOnce(&str, usize, &mut [u8]) -> Option<usize>,
) -> Result<[u8; 32], &'static str> {
    // A byte beyond the fixed payload detects suffixes without heap allocation
    // or an unbounded read. No received tail field can select this mode/run.
    let mut bytes = [0; 65];
    let n = read(libos_common::gtk_cold_capture::RUN_PATH, 0, &mut bytes)
        .ok_or("cold_retirement_run_read_failed")?;
    let exact = bytes.get(..n).ok_or("cold_retirement_run_invalid")?;
    libos_common::gtk_cold_capture::run_digest(exact).ok_or("cold_retirement_run_invalid")
}
fn drain_ready_steps(
    mut step: impl FnMut() -> Result<bool, &'static str>,
) -> Result<(), &'static str> {
    for _ in 0..READY_SERVICE_STEPS {
        if !step()? {
            break;
        }
    }
    Ok(())
}

// Diagnostic timestamps use one already exposed EL0 counter. The encoded
// unit is ns; hardware resolution depends on CNTFRQ and is not in this wire.
// Zero denotes unavailable conversion, never a fabricated elapsed duration.
struct InputCounterClock;
static INPUT_COUNTER_CLOCK: InputCounterClock = InputCounterClock;

// Only the guest counter read and the host test use the conversion.
#[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
fn input_counter_nanoseconds(counter: u64, frequency_hz: u64) -> Option<u64> {
    if counter == 0 || frequency_hz == 0 {
        return None;
    }
    let ns = u64::try_from(u128::from(counter) * 1_000_000_000 / u128::from(frequency_hz)).ok()?;
    (ns != 0).then_some(ns)
}

impl KlogClock for InputCounterClock {
    fn counter(&self) -> u64 {
        #[cfg(all(target_arch = "aarch64", target_os = "none", not(test)))]
        {
            let frequency: u64;
            let counter: u64;
            // Kernel boot/secondary entry already exposes these registers.
            // No physical-counter switch, clamp, reset or new permission.
            unsafe {
                core::arch::asm!(
                    "isb", "mrs {frequency}, cntfrq_el0", "mrs {counter}, cntvct_el0",
                    frequency = out(reg) frequency, counter = out(reg) counter,
                    options(nostack, preserves_flags),
                );
            }
            return input_counter_nanoseconds(counter, frequency).unwrap_or(0);
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none", not(test))))]
        {
            0
        }
    }
}
#[cfg(all(target_arch = "aarch64", not(test)))]
struct ActiveBuffer(UnsafeCell<KlogAlignedBuffer<CHUNK>>);
#[cfg(all(target_arch = "aarch64", not(test)))]
unsafe impl Sync for ActiveBuffer {}
#[cfg(all(target_arch = "aarch64", not(test)))]
static ACTIVE: ActiveBuffer = ActiveBuffer(UnsafeCell::new(KlogAlignedBuffer::zeroed()));

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Descriptor,
    First,
    AwaitFirst,
    Second,
    AwaitSecond,
    Done,
    WaitWitness,
    Witness,
    AwaitWitness,
    Target,
    AwaitTarget,
    TargetDone,
    ParentFinal,
    AwaitParentFinal,
    #[cfg(feature = "mac-graphics-interaction12")]
    DiagnosticTail,
    #[cfg(feature = "mac-graphics-interaction12")]
    AwaitDiagnosticTail,
    #[cfg(feature = "gio-proxy-diagnostic")]
    Gio,
    Invalid,
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
struct TargetWindow {
    generation: u64,
    pages_digest: abi::proof::Digest256,
    scope: Option<target::Scope>,
    next: u64,
    record: Option<target::Record>,
    ready: Option<(target::Ready, abi::proof::Digest256)>,
    input: Option<(target::Input, abi::proof::Digest256)>,
    gpu_frame: Option<(
        libos_common::mac_graphics_gpu::GpuFrameV1,
        abi::proof::Digest256,
    )>,
    keymap_seat: Option<libos_common::mac_graphics_seat::GtkSeatV1>,
    stopped: Option<(target::Stopped, abi::proof::Digest256)>,
    parent_closed: Option<(target::ParentClosed, abi::proof::Digest256)>,
    cpu_ack_published: bool,
    failed: bool,
}
/// The relay serves the fixed Mac graphics profile only: its failure records
/// carry the graphics envelope. The plain CPU-frame target profile is retired
/// (`input-bootstrap-export` without Mac graphics or GIO does not compile).
#[cfg(not(feature = "mac-graphics-interaction12"))]
fn decode_target_failure(
    bytes: &[u8],
) -> Option<(
    target::Failure,
    Option<libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1>,
    Option<libos_common::mac_graphics_keymap::LifecycleV1>,
    Option<abi::initial_image_activation::FailureObservationV1>,
)> {
    libos_common::mac_graphics_frame::decode_failure(bytes).map(
        |(failure, _, _, _, _, _, _, wait, lifecycle, activation)| {
            (failure, Some(wait), lifecycle, activation)
        },
    )
}
#[cfg(not(feature = "mac-graphics-interaction12"))]
impl TargetWindow {
    fn validate_parent_final(
        &self,
        receipt: libos_common::input_parent_final::Receipt,
    ) -> Result<[u8; libos_common::input_parent_final::BYTES], &'static str> {
        let (parent, digest) = self.parent_closed.ok_or("input_parent_closed_missing")?;
        if self.failed
            || self.next != target::FINAL_SEQUENCE + 1
            || self.record.is_some()
            || !receipt.valid()
            || receipt.mode != target::ExpectedStoppedMode::Virgl
            || receipt.parent != parent
            || receipt.parent_digest != digest
        {
            return Err("input_parent_final_binding_invalid");
        }
        Ok(receipt.encode())
    }
    fn validate_and_retain(
        &mut self,
        record: target::Record,
    ) -> Result<alloc::vec::Vec<u8>, &'static str> {
        if self.record.is_some() {
            return Err("input_target_pending_record_exists");
        }
        self.validate(&record)?;
        let bytes = record.encode().ok_or("input_target_record_encode_failed")?;
        self.record = Some(record); // retained after matches/encode, before transport effects
        Ok(bytes)
    }
    fn publish_cpu_ack_with(
        &mut self,
        publish: impl FnOnce(&target::Record) -> Result<(), ()>,
    ) -> Result<(), &'static str> {
        let record = self
            .record
            .as_ref()
            .ok_or("input_target_pending_record_missing")?;
        if !self.cpu_ack_published {
            publish(record).map_err(|_| "input_target_cpu_ack_publish_failed")?;
            self.cpu_ack_published = true;
        }
        Ok(())
    }
    fn validate(&mut self, record: &target::Record) -> Result<(), &'static str> {
        if record.sequence != self.next {
            return Err("input_target_record_gap");
        }
        let challenge = self.scope.ok_or("input_target_challenge_missing")?;
        if record.kind == target::FAILED {
            let (failure, wait, lifecycle, activation) =
                decode_target_failure(&record.payload[..record.length])
                    .ok_or("input_target_failure_wire_invalid")?;
            if failure.prior_sequence + 1 != record.sequence
                || !(failure.scope == challenge || failure.scope.same_challenge(&challenge))
            {
                return Err("input_target_failure_scope_invalid");
            }
            if let Some((frame, _)) = self.gpu_frame
                && !wait.is_some_and(|v| {
                    v.matches_binding(
                        frame.gtk.pid,
                        frame.gtk.request_seq,
                        frame.gtk.request_trace,
                    )
                })
            {
                return Err("input_target_wait_guard_source_binding_invalid");
            }
            if let Some((frame, _)) = self.gpu_frame
                && lifecycle.is_some_and(|v| {
                    !libos_common::mac_graphics_frame::keymap_lifecycle_matches_source(
                        &v,
                        &frame.gtk,
                        self.keymap_seat.as_ref(),
                    )
                })
            {
                return Err("input_target_keymap_lifecycle_source_binding_invalid");
            }
            if let Some((frame, _)) = self.gpu_frame
                && activation.is_some_and(|v| v.target_pid != frame.gtk.pid)
            {
                return Err("input_target_activation_target_binding_invalid");
            }
            self.failed = true;
            return Ok(());
        }
        if target::RECORD_KINDS.get(self.next.saturating_sub(1) as usize) != Some(&record.kind) {
            return Err("input_target_record_kind_invalid");
        }
        let bytes = &record.payload[..record.length];
        match record.kind {
            target::READY => {
                let ready =
                    target::Ready::decode(bytes).ok_or("input_target_ready_wire_invalid")?;
                if !ready.scope.same_challenge(&challenge) {
                    return Err("input_target_ready_scope_invalid");
                }
                self.ready = Some((ready, record.digest));
            }
            target::OPEN | target::ARMED => {
                let scope = target::Scope::decode(bytes).ok_or("input_target_scope_invalid")?;
                if Some(scope) != self.ready.map(|v| v.0.scope) {
                    return Err("input_target_open_armed_scope_invalid");
                }
            }
            target::INPUT => {
                let (ready, digest) = self.ready.ok_or("input_target_ready_missing")?;
                let input =
                    target::Input::decode(bytes).ok_or("input_target_input_wire_invalid")?;
                if !input.matches(&ready, digest) || !input.program_complete(&ready) {
                    return Err("input_target_input_invalid");
                }
                self.input = Some((input, record.digest));
            }
            target::FRAME => {
                let (ready, digest) = self.ready.ok_or("input_target_ready_missing")?;
                let frame = libos_common::mac_graphics_gpu::GpuFrameV1::decode(bytes)
                    .ok_or("input_target_gpu_frame_wire_invalid")?;
                if !frame.matches(
                    &ready,
                    digest,
                    self.input.as_ref().map(|(v, d)| (v, *d)),
                    self.gpu_frame.as_ref().map(|(v, d)| (v, *d)),
                ) {
                    return Err("input_target_gpu_frame_chain_invalid");
                }
                if let Some(seat) = frame.seat {
                    self.keymap_seat = Some(seat);
                }
                self.gpu_frame = Some((frame, record.digest));
            }
            target::STOPPED => {
                let (ready, digest) = self.ready.ok_or("input_target_ready_missing")?;
                let stopped = libos_common::mac_graphics_gpu::GpuStoppedV1::decode(bytes)
                    .ok_or("input_target_gpu_stopped_wire_invalid")?;
                let (frame, frame_digest) =
                    self.gpu_frame.ok_or("input_target_gpu_frame_missing")?;
                if !stopped.matches(
                    &ready,
                    digest,
                    self.input.ok_or("input_target_input_missing")?.1,
                    &frame,
                    frame_digest,
                ) {
                    return Err("input_target_gpu_closure_invalid");
                }
                self.stopped = Some((stopped.stopped, record.digest));
            }
            target::PARENT_CLOSED => {
                let (stopped, digest) = self.stopped.ok_or("input_target_stopped_missing")?;
                let parent = target::ParentClosed::decode(bytes)
                    .ok_or("input_target_parent_wire_invalid")?;
                if !parent.matches(&stopped, digest) {
                    return Err("input_target_parent_invalid");
                }
                self.parent_closed = Some((parent, record.digest));
            }
            _ => return Err("input_target_kind_invalid"),
        }
        Ok(())
    }
}
#[cfg(feature = "mac-graphics-interaction12")]
include!("input_bootstrap_export/interaction_transport.rs");
pub(super) struct Producer<'a> {
    grant: Grant,
    descriptor: k::ArtifactStreamDescriptorV1,
    ring: KlogRing<'a>,
    phase: Phase,
    record_seq: u64,
    record_prod: u64,
    record_cons: u64,
    ack_seq: u64,
    ack_prod: u64,
    ack_cons: u64,
    publication: u64,
    status_generation: u64,
    accepted: u64,
    pending: Option<k::ArtifactChunkFrameV1>,
    record_peer_ready: bool,
    ack_peer_ready: bool,
    mailbox: Option<usize>,
    witness: Option<wire::Witness>,
    audit: Option<abi::iommu_activation::DeniedAudit>,
    evidence: Option<abi::iommu_activation::Evidence>,
    rejections: Option<abi::iommu_activation::RejectionAudit>,
    committed: Option<abi::iommu_activation::CommitReceipt>,
    normal: Option<abi::iommu_activation::NormalDmaAudit>,
    target: Option<TargetWindow>,
    #[cfg(feature = "mac-graphics-interaction12")]
    retirement_mode: Option<retire::Mode>,
    #[cfg(feature = "mac-graphics-interaction12")]
    retirement_tail: Option<retirement::TailCollector>,
    #[cfg(feature = "mac-graphics-interaction12")]
    retirement_record: Option<alloc::vec::Vec<u8>>,
    #[cfg(feature = "mac-graphics-interaction12")]
    retirement_ack_published: bool,
    #[cfg(feature = "mac-graphics-interaction12")]
    retirement_final_digest: Option<abi::proof::Digest256>,
    /// The first failure the receiver service reported, published once as a
    /// witness. The receiver itself is `crate::input_receiver`.
    receiver_failure: Option<crate::input_receiver::Failure>,
    receiver_base: Option<usize>,
    #[cfg(feature = "gio-proxy-diagnostic")]
    gio: Option<gio_transport::GioPort>,
}

#[cfg(all(target_arch = "aarch64", not(test)))]
pub(super) unsafe fn start(
    boot: &libos_common::bootinfo::BootInfo,
) -> Result<Producer<'static>, &'static str> {
    let pid = kagiroi_rt::process::getpid().map_err(|_| "input_export_pid_unavailable")?;
    if pid != wire::TARGET_PID {
        return Err("input_export_wrong_target");
    }
    let grant = unsafe { boot.initial_image_export_grant_v1(&wire::request(), pid) }
        .map_err(|_| "input_export_bad_grant")?
        .ok_or("input_export_missing_grant")?;
    let caps = unsafe { boot.cap_array() };
    let descriptor = wire::descriptor(
        &grant,
        caps[grant.projection_cap.offset as usize].res_id,
        caps[grant.stream_eventtx.offset as usize].res_id,
        caps[grant.ack_eventtx.offset as usize].res_id,
    );
    let buffer = unsafe { (&mut *ACTIVE.0.get()).as_mut_slice() };
    let (evidence_grant, caps) =
        unsafe { boot.input_evidence_caps(pid, abi::input_evidence::DIAGNOSTICS) }
            .map_err(|_| "input_witness_grants_invalid")?
            .ok_or("input_witness_grants_missing")?;
    // The command pages are mapped by the receiver (`crate::input_receiver`),
    // which this export only observes.
    for slot in 0..2 {
        kagiroi_compat_rt::exo_page_map_rootless(
            &caps[4 + slot],
            target::BASE + slot * 4096,
            if slot == 0 {
                libos_common::cap::Perm::R
            } else {
                libos_common::cap::Perm::R | libos_common::cap::Perm::W
            },
        )
        .map_err(|_| "input_target_peer_map_failed")?;
    }
    let mut producer = unsafe { Producer::new(grant, descriptor, buffer) }?;
    if !cfg!(feature = "gio-proxy-diagnostic") {
        producer.mailbox = Some(wire::MAILBOX_BASE);
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        {
            producer.target = Some(TargetWindow {
                generation: evidence_grant.generation,
                pages_digest: target::pages_digest(
                    evidence_grant.source_owner,
                    libos_common::spawn_policy::DISPLAYOS_PID,
                    evidence_grant.generation,
                    &caps[4..6],
                )
                .ok_or("input_target_peer_pages_invalid")?,
                scope: None,
                next: 1,
                record: None,
                ready: None,
                input: None,
                gpu_frame: None,
                keymap_seat: None,
                stopped: None,
                parent_closed: None,
                cpu_ack_published: false,
                failed: false,
            });
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            let digest = target::pages_digest(
                evidence_grant.source_owner,
                libos_common::spawn_policy::DISPLAYOS_PID,
                evidence_grant.generation,
                &caps[4..6],
            )
            .ok_or("input_target_peer_pages_invalid")?;
            producer.target = Some(TargetWindow::new(evidence_grant.generation, digest));
        }
        producer.receiver_base = Some(wire::RECEIVER_IO_BASE);
    }
    #[cfg(feature = "gio-proxy-diagnostic")]
    {
        if !unsafe { libos_common::gio_probe_transport::fresh(target::BASE + PAGE) } {
            return Err("gio_diag_peer_producer_not_fresh");
        }
        // Only the two Kernel-granted peer pages are mapped for GIO. The old
        // mailbox/witness/receiver/input actor remains absent.
        producer.gio = Some(gio_transport::GioPort::new());
    }
    Ok(producer)
}

impl<'a> Producer<'a> {
    /// Caller owns the local pages and the active buffer for the entire process
    /// lifetime. Shape checks here neither mint nor authenticate those owners.
    unsafe fn new(
        grant: Grant,
        descriptor: k::ArtifactStreamDescriptorV1,
        buffer: &'a mut [u8],
    ) -> Result<Self, &'static str> {
        if grant.target_full_pid != wire::TARGET_PID
            || grant.export_generation == 0
            || descriptor.producer_id != wire::TARGET_PID
            || descriptor.producer_kind != k::KlogProducerKind::DiagnosticsOS as u16
        {
            return Err("input_export_identity_invalid");
        }
        for (index, kind, producer) in [
            (1, a::ArtifactStreamSplitRingKindV2::Records, true),
            (4, a::ArtifactStreamSplitRingKindV2::Acknowledgements, false),
        ] {
            let address = grant.regions[index].start_va as usize;
            for i in 0..PAGE {
                if unsafe { core::ptr::read_volatile((address + i) as *const u8) } != 0 {
                    return Err("input_export_page_not_fresh");
                }
            }
            let binding = a::ArtifactStreamSplitRingBindingV2 {
                kind,
                export_generation: grant.export_generation,
                export_identity_digest: grant.export_identity_digest,
            };
            let mut page = [0; PAGE];
            if producer {
                a::init_split_ring_producer_page_v2(&mut page, binding)
            } else {
                a::init_split_ring_consumer_page_v2(&mut page, binding)
            }
            .map_err(|_| "input_export_page_init_invalid")?;
            for (i, byte) in page.iter().enumerate().skip(4) {
                unsafe {
                    core::ptr::write_volatile((address + i) as *mut u8, *byte);
                }
            }
            unsafe { &*(address as *const AtomicU32) }.store(
                u32::from_le_bytes(page[..4].try_into().unwrap()).to_le(),
                Ordering::Release,
            );
        }
        let frozen = unsafe {
            core::slice::from_raw_parts_mut(
                grant.regions[0].start_va as *mut u8,
                grant.regions[0].byte_len as usize,
            )
        };
        let ring = KlogRing::init_v2_with_frozen_chunks_and_clock(
            buffer,
            frozen,
            CHUNK,
            wire::TARGET_PID,
            k::KlogProducerKind::DiagnosticsOS,
            &INPUT_COUNTER_CLOCK,
        )
        .map_err(|_| "input_export_ring_init_invalid")?;
        let body = wire::static_body(&grant, &descriptor);
        let page = k::ArtifactStreamControlPageV1 {
            header: k::ArtifactStreamControlPageHeaderV1 {
                magic: k::ARTIFACT_STREAM_CONTROL_PAGE_MAGIC_V1,
                version: k::ARTIFACT_STREAM_CONTROL_PAGE_VERSION_V1,
                header_len: core::mem::size_of::<k::ArtifactStreamControlPageHeaderV1>() as u16,
                page_len: PAGE as u32,
                publication_seq: 0,
                static_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_STATIC_OFFSET_V1,
                static_len: core::mem::size_of::<k::ArtifactStreamControlPageStaticV1>() as u16,
                dynamic_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_OFFSET_V1,
                dynamic_len: core::mem::size_of::<k::ArtifactStreamControlPageDynamicV1>() as u16,
                slots_offset: k::ARTIFACT_STREAM_CONTROL_PAGE_SLOTS_OFFSET_V1,
                slot_len: core::mem::size_of::<k::ArtifactStreamControlPageSlotV1>() as u16,
                slot_count: k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1 as u16,
                reserved0: 0,
                generation: body.producer_generation,
                reserved: [0; 16],
            },
            static_body: body,
            dynamic_body: k::ArtifactStreamControlPageDynamicV1::default(),
            slots: [k::ArtifactStreamControlPageSlotV1::ZERO;
                k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1],
            reserved: [0; 3008],
        };
        let address = grant.regions[5].start_va as *mut k::ArtifactStreamControlPageV1;
        for i in 0..PAGE {
            if unsafe { core::ptr::read_volatile((address as *const u8).add(i)) } != 0 {
                return Err("input_export_status_not_fresh");
            }
        }
        unsafe {
            core::ptr::write(address, page);
        }
        let mut this = Self {
            grant,
            descriptor,
            ring,
            phase: Phase::Descriptor,
            record_seq: 1,
            record_prod: 0,
            record_cons: 0,
            ack_seq: 1,
            ack_prod: 0,
            ack_cons: 0,
            publication: 0,
            status_generation: 0,
            accepted: 0,
            pending: None,
            record_peer_ready: false,
            ack_peer_ready: false,
            mailbox: None,
            witness: None,
            audit: None,
            evidence: None,
            rejections: None,
            committed: None,
            normal: None,
            target: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            retirement_mode: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            retirement_tail: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            retirement_record: None,
            #[cfg(feature = "mac-graphics-interaction12")]
            retirement_ack_published: false,
            #[cfg(feature = "mac-graphics-interaction12")]
            retirement_final_digest: None,
            receiver_failure: None,
            receiver_base: None,
            #[cfg(feature = "gio-proxy-diagnostic")]
            gio: None,
        };
        this.publish_status()?;
        Ok(this)
    }
    fn binding(
        &self,
        kind: a::ArtifactStreamSplitRingKindV2,
    ) -> a::ArtifactStreamSplitRingBindingV2 {
        a::ArtifactStreamSplitRingBindingV2 {
            kind,
            export_generation: self.grant.export_generation,
            export_identity_digest: self.grant.export_identity_digest,
        }
    }
    fn push(&mut self, record: a::ArtifactStreamSplitRecordBytesV2) -> Result<bool, &'static str> {
        let p = unsafe { snapshot(self.grant.regions[1].start_va as usize) };
        let c = unsafe { snapshot(self.grant.regions[2].start_va as usize) };
        let p = p.map_err(|_| "input_export_local_record_reset")?;
        let c = match c {
            Ok(c) => c,
            Err(_) if !self.record_peer_ready => return Ok(false),
            Err(_) => return Err("input_export_record_peer_reset"),
        };
        let binding = self.binding(a::ArtifactStreamSplitRingKindV2::Records);
        let ring = if cfg!(feature = "gio-proxy-diagnostic") {
            let view = match unsafe {
                libos_common::gio_probe_transport::read_host_record_consumer(
                    self.grant.regions[libos_common::gio_probe_transport::HOST_CONTROL_REGION]
                        .start_va as usize,
                    binding,
                )
            } {
                Ok(value) => value,
                Err(a::ArtifactStreamSplitRingErrorV2::NotReady) => return Ok(false),
                Err(_) => return Err("gio_diag_record_sidecar_invalid"),
            };
            view.ring(&p, binding)
                .map_err(|_| "input_export_record_envelope_invalid")?
        } else {
            a::ArtifactStreamSplitRingSnapshotV2::validate(&p, &c, binding)
                .map_err(|_| "input_export_record_envelope_invalid")?
        };
        if ring.producer_cursor() != self.record_prod || ring.consumer_cursor() < self.record_cons {
            return Err("input_export_record_cursor_changed");
        }
        self.record_peer_ready = true;
        let next = ring
            .producer_cursor_after(&record)
            .map_err(|_| "input_export_record_full_or_invalid")?;
        for (offset, bytes) in ring
            .record_writes(&record)
            .map_err(|_| "input_export_record_write_invalid")?
        {
            for (i, b) in bytes.iter().enumerate() {
                unsafe {
                    core::ptr::write_volatile(
                        (self.grant.regions[1].start_va as usize + offset + i) as *mut u8,
                        *b,
                    );
                }
            }
        }
        unsafe { cursor(self.grant.regions[1].start_va as usize) }
            .store(next.to_le(), Ordering::Release);
        self.record_prod = next;
        self.record_cons = ring.consumer_cursor();
        self.record_seq = self
            .record_seq
            .checked_add(1)
            .ok_or("input_export_record_sequence_exhausted")?;
        Ok(true)
    }
    fn freeze(&mut self, phase: u16) -> Result<(), &'static str> {
        if self.pending.is_some() {
            return Ok(());
        }
        let record = wire::Record {
            phase,
            export_generation: self.grant.export_generation,
            host_commit: self.accepted,
            export_identity: self.grant.export_identity_digest,
        }
        .encode();
        unsafe {
            self.ring.emit_raw(KlogRawEventInput {
                event_id: wire::EVENT_ID,
                meta: 0,
                actor_id: k::ActorId::DiagnosticsOS as u32,
                entity_id: 0,
                correlation_id: 0,
                aux: u64::from(phase),
                payload_ptr: record.as_ptr(),
                payload_len: record.len() as u16,
            })
        }
        .map_err(|_| "input_export_event_emit_failed")?;
        let frozen = self
            .ring
            .freeze_current_chunk_for_artifact_snapshot()
            .ok_or("input_export_freeze_failed")?;
        self.pending = self.ring.artifact_publish_frame(
            self.descriptor.stream_id,
            wire::TARGET_PID,
            frozen.chunk_seq,
        );
        if self.pending.is_none() {
            return Err("input_export_frame_missing");
        }
        Ok(())
    }
    // Status belongs to the frame publication, and must happen-before the
    // record cursor. A reader observes the cursor before reading this seqlock.
    fn publish_pending_frame_with(
        &mut self,
        push: impl FnOnce(&mut Self, a::ArtifactStreamSplitRecordBytesV2) -> Result<bool, &'static str>,
    ) -> Result<bool, &'static str> {
        let frame = self.pending.ok_or("input_export_pending_frame_missing")?;
        self.publish_status()?;
        let record = a::ArtifactStreamSplitRecordBytesV2::frame(self.record_seq, &frame);
        push(self, record)
    }
    fn acknowledge(&mut self) -> Result<bool, &'static str> {
        self.acknowledge_with_tail(|_bytes, _published| {
            #[cfg(feature = "mac-graphics-interaction12")]
            {
                let part = retirement::TailPart::decode(_bytes)
                    .ok_or("retirement_pending_part_invalid")?;
                if !_published {
                    unsafe { retirement::publish_tail_ack(target::BASE + PAGE, &part) }
                        .map_err(|_| "retirement_cpu_ack_failed")?;
                }
                unsafe { retirement::tail_ack_consumed(target::BASE, part.sequence) }
                    .map_err(|_| "retirement_cpu_cursor_invalid")
            }
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            {
                Err("retirement_not_selected")
            }
        })
    }
    fn acknowledge_with_tail(
        &mut self,
        mut _tail_effect: impl FnMut(&[u8], bool) -> Result<bool, &'static str>,
    ) -> Result<bool, &'static str> {
        let p = unsafe { snapshot(self.grant.regions[3].start_va as usize) };
        let c = unsafe { snapshot(self.grant.regions[4].start_va as usize) };
        let p = match p {
            Ok(p) => p,
            Err(_) if !self.ack_peer_ready => return Ok(false),
            Err(_) => return Err("input_export_ack_peer_reset"),
        };
        let c = c.map_err(|_| "input_export_local_ack_reset")?;
        let ring = a::ArtifactStreamSplitRingSnapshotV2::validate(
            &p,
            &c,
            self.binding(a::ArtifactStreamSplitRingKindV2::Acknowledgements),
        )
        .map_err(|_| "input_export_ack_envelope_invalid")?;
        if ring.consumer_cursor() != self.ack_cons || ring.producer_cursor() < self.ack_prod {
            return Err("input_export_ack_cursor_changed");
        }
        self.ack_peer_ready = true;
        let (record, next) = match ring.read_record() {
            Ok(v) => v,
            Err(a::ArtifactStreamSplitRingErrorV2::Empty) => return Ok(false),
            Err(_) => return Err("input_export_ack_record_invalid"),
        };
        let expected = self.pending.ok_or("input_export_ack_without_frame")?;
        #[cfg(feature = "mac-graphics-interaction12")]
        let (ack, configured_mode) = if record.kind
            == a::ArtifactStreamRecordKind::ConfiguredHostAck
        {
            if self.phase != Phase::AwaitWitness
                || self.accepted != 2
                || self.ack_seq != 3
                || expected.chunk_seq != 2
                || self.retirement_mode.is_some()
            {
                return Err("retirement_config_phase_invalid");
            }
            let (ack, mode) =
                retirement::decode_configured_ack(&record.payload[..record.payload_len as usize])
                    .ok_or("retirement_config_ack_invalid")?;
            if ack.host_commit_seq != 3 {
                return Err("retirement_config_host_commit_invalid");
            }
            (ack, Some(mode))
        } else {
            if self.phase == Phase::AwaitWitness && self.ack_seq == 3 {
                return Err("retirement_configuration_missing");
            }
            (
                record
                    .ack()
                    .map_err(|_| "input_export_ack_decode_invalid")?,
                None,
            )
        };
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let ack = record
            .ack()
            .map_err(|_| "input_export_ack_decode_invalid")?;
        if record.record_seq != self.ack_seq || ack.chunk_seq != expected.chunk_seq {
            return Err("input_export_ack_sequence_invalid");
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        if let Some(bytes) = self.retirement_record.as_ref() {
            self.ring
                .artifact_validate_host_ack(ack, self.descriptor.stream_id, wire::TARGET_PID)
                .map_err(|_| "retirement_host_ack_invalid")?;
            let consumed = _tail_effect(bytes, self.retirement_ack_published)?;
            self.retirement_ack_published = true;
            if !consumed {
                return Ok(false);
            }
        }
        if let Some(target) = self.target.as_mut().filter(|t| t.record.is_some()) {
            // Pure validation leaves the frozen slot, status and all transport
            // cursors unchanged while the actual target consumes its CPU ACK.
            self.ring
                .artifact_validate_host_ack(ack, self.descriptor.stream_id, wire::TARGET_PID)
                .map_err(|_| "input_target_host_ack_binding_invalid")?;
            target.publish_cpu_ack_with(|record| unsafe {
                target::publish_ack(libos_common::input_target_window::BASE + 4096, record)
            })?;
            let target_record = target
                .record
                .as_ref()
                .ok_or("input_target_pending_record_missing")?;
            if !unsafe {
                target::read_ack_consumed(
                    libos_common::input_target_window::BASE,
                    target_record.sequence,
                )
            }
            .map_err(|_| "input_target_cpu_ack_consumption_invalid")?
            {
                return Ok(false);
            }
        }
        self.ring
            .artifact_accept_host_ack(ack, self.descriptor.stream_id, wire::TARGET_PID)
            .map_err(|_| "input_export_ack_binding_invalid")?;
        #[cfg(feature = "mac-graphics-interaction12")]
        if let Some(mode) = configured_mode {
            self.retirement_mode = Some(mode);
        }
        unsafe { cursor(self.grant.regions[4].start_va as usize) }
            .store(next.to_le(), Ordering::Release);
        self.ack_cons = next;
        self.ack_prod = ring.producer_cursor();
        self.ack_seq = self
            .ack_seq
            .checked_add(1)
            .ok_or("input_export_ack_sequence_exhausted")?;
        self.accepted = self
            .accepted
            .checked_add(1)
            .ok_or("input_export_ack_count_exhausted")?;
        self.pending = None;
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            self.retirement_record = None;
            self.retirement_ack_published = false;
        }
        if let Some(target) = self.target.as_mut().filter(|t| t.record.is_some()) {
            target.next = target
                .next
                .checked_add(1)
                .ok_or("input_target_sequence_exhausted")?;
            target.record = None;
            target.cpu_ack_published = false;
        }
        Ok(true)
    }
    pub(super) fn service(&mut self) -> Result<(), &'static str> {
        drain_ready_steps(|| {
            let before = self.phase;
            self.service_once()?;
            Ok(self.phase != before)
        })
    }
    fn service_once(&mut self) -> Result<(), &'static str> {
        if self.phase == Phase::Invalid {
            return Err("input_export_invalidated");
        }
        let result = (|| {
            if self.phase == Phase::WaitWitness {
                if let Some(failure) = self.receiver_failure.take() {
                    self.record_receiver_failure(failure.sequence, failure.stage, failure.detail);
                }
            }
            match self.phase {
                Phase::Descriptor => {
                    if self.push(a::ArtifactStreamSplitRecordBytesV2::descriptor(
                        self.record_seq,
                        &self.descriptor,
                    ))? {
                        self.phase = Phase::First;
                    }
                }
                Phase::First => {
                    self.freeze(1)?;
                    if self.publish_pending_frame_with(Self::push)? {
                        self.phase = Phase::AwaitFirst;
                    }
                }
                Phase::AwaitFirst => {
                    if self.acknowledge()? {
                        self.phase = Phase::Second;
                    }
                }
                Phase::Second => {
                    self.freeze(2)?;
                    if self.publish_pending_frame_with(Self::push)? {
                        self.phase = Phase::AwaitSecond;
                    }
                }
                Phase::AwaitSecond => {
                    if self.acknowledge()? {
                        #[cfg(feature = "gio-proxy-diagnostic")]
                        if self.gio.is_some() {
                            self.phase = Phase::Gio;
                            return Ok(());
                        }
                        if self.mailbox.is_some() {
                            // The receiver announced this session at start;
                            // the Root's result is only observed from here.
                            self.phase = Phase::WaitWitness;
                        } else {
                            self.phase = Phase::Done;
                        }
                    }
                }
                Phase::WaitWitness => {
                    if let Some(value) = unsafe {
                        wire::read_mailbox_witness(
                            self.mailbox.ok_or("input_witness_mapping_missing")?,
                        )
                    } {
                        if value.export_generation != self.grant.export_generation
                            || value.export_identity != self.grant.export_identity_digest
                        {
                            return Err("input_witness_foreign_export");
                        }
                        self.audit = unsafe {
                            wire::read_mailbox_audit(
                                self.mailbox.ok_or("input_audit_mapping_missing")?,
                                &value,
                            )
                        }
                        .map_err(|_| "input_audit_bundle_invalid")?;
                        self.evidence = unsafe {
                            wire::read_mailbox_evidence(
                                self.mailbox.ok_or("input_evidence_mapping_missing")?,
                                &value,
                                self.audit.as_ref(),
                            )
                        }
                        .map_err(|_| "input_evidence_bundle_invalid")?;
                        self.rejections = unsafe {
                            wire::read_mailbox_rejections(
                                self.mailbox.ok_or("input_rejections_mapping_missing")?,
                                self.evidence.as_ref(),
                            )
                        }
                        .map_err(|_| "input_rejections_bundle_invalid")?;
                        self.committed = unsafe {
                            wire::read_mailbox_commit(
                                self.mailbox.ok_or("input_commit_mapping_missing")?,
                                &value,
                                self.evidence.as_ref(),
                            )
                        }
                        .map_err(|_| "input_commit_bundle_invalid")?;
                        self.normal = unsafe {
                            wire::read_mailbox_normal_dma(
                                self.receiver_base.unwrap_or(0),
                                &value,
                                self.evidence.as_ref(),
                                self.committed.as_ref(),
                            )
                        }
                        .map_err(|_| "input_normal_bundle_invalid")?;
                        self.witness = Some(value);
                        self.phase = Phase::Witness;
                    }
                }
                Phase::Witness => {
                    if self.pending.is_none() {
                        let payload = self.witness.ok_or("input_witness_result_missing")?.encode();
                        unsafe {
                            self.ring.emit_raw(KlogRawEventInput {
                                event_id: wire::WITNESS_EVENT_ID,
                                meta: 0,
                                actor_id: k::ActorId::DiagnosticsOS as u32,
                                entity_id: 0,
                                correlation_id: 0,
                                aux: 0,
                                payload_ptr: payload.as_ptr(),
                                payload_len: payload.len() as u16,
                            })
                        }
                        .map_err(|_| "input_witness_emit_failed")?;
                        if let Some(audit) = self.audit.as_ref() {
                            let bytes = audit.encode();
                            unsafe {
                                self.ring.emit_raw(KlogRawEventInput {
                                    event_id: wire::AUDIT_EVENT_ID,
                                    meta: 0,
                                    actor_id: k::ActorId::DiagnosticsOS as u32,
                                    entity_id: 0,
                                    correlation_id: 0,
                                    aux: 0,
                                    payload_ptr: bytes.as_ptr(),
                                    payload_len: bytes.len() as u16,
                                })
                            }
                            .map_err(|_| "input_audit_emit_failed")?;
                        }
                        if let Some(evidence) = self.evidence.as_ref() {
                            let bytes = evidence.encode();
                            unsafe {
                                self.ring.emit_raw(KlogRawEventInput {
                                    event_id: wire::EVIDENCE_EVENT_ID,
                                    meta: 0,
                                    actor_id: k::ActorId::DiagnosticsOS as u32,
                                    entity_id: 0,
                                    correlation_id: 0,
                                    aux: 0,
                                    payload_ptr: bytes.as_ptr(),
                                    payload_len: bytes.len() as u16,
                                })
                            }
                            .map_err(|_| "input_evidence_emit_failed")?;
                        }
                        if let Some(rejections) = self.rejections.as_ref() {
                            let bytes = rejections.encode();
                            unsafe {
                                self.ring.emit_raw(KlogRawEventInput {
                                    event_id: wire::REJECTION_EVENT_ID,
                                    meta: 0,
                                    actor_id: k::ActorId::DiagnosticsOS as u32,
                                    entity_id: 0,
                                    correlation_id: 0,
                                    aux: 0,
                                    payload_ptr: bytes.as_ptr(),
                                    payload_len: bytes.len() as u16,
                                })
                            }
                            .map_err(|_| "input_rejections_emit_failed")?;
                        }
                        if let Some(receipt) = self.committed.as_ref() {
                            let bytes = receipt.encode();
                            unsafe {
                                self.ring.emit_raw(KlogRawEventInput {
                                    event_id: wire::COMMIT_EVENT_ID,
                                    meta: 0,
                                    actor_id: k::ActorId::DiagnosticsOS as u32,
                                    entity_id: 0,
                                    correlation_id: 0,
                                    aux: 0,
                                    payload_ptr: bytes.as_ptr(),
                                    payload_len: bytes.len() as u16,
                                })
                            }
                            .map_err(|_| "input_commit_emit_failed")?;
                        }
                        if let Some(normal) = self.normal.as_ref() {
                            let bytes = normal.encode();
                            unsafe {
                                self.ring.emit_raw(KlogRawEventInput {
                                    event_id: wire::NORMAL_DMA_EVENT_ID,
                                    meta: 0,
                                    actor_id: k::ActorId::DiagnosticsOS as u32,
                                    entity_id: 0,
                                    correlation_id: 0,
                                    aux: 0,
                                    payload_ptr: bytes.as_ptr(),
                                    payload_len: bytes.len() as u16,
                                })
                            }
                            .map_err(|_| "input_normal_emit_failed")?;
                        }
                        let frozen = self
                            .ring
                            .freeze_current_chunk_for_artifact_snapshot()
                            .ok_or("input_witness_freeze_failed")?;
                        self.pending = self.ring.artifact_publish_frame(
                            self.descriptor.stream_id,
                            wire::TARGET_PID,
                            frozen.chunk_seq,
                        );
                    }
                    if self.publish_pending_frame_with(Self::push)? {
                        self.phase = Phase::AwaitWitness;
                    }
                }
                Phase::AwaitWitness => {
                    if self.acknowledge()? {
                        self.phase = Phase::Done;
                    }
                }
                Phase::Done => {
                    self.begin_target_window()?;
                }
                Phase::Target => {
                    self.publish_target_record()?;
                }
                Phase::AwaitTarget => {
                    if self.acknowledge()? {
                        let target = self.target.as_ref().ok_or("input_target_owner_missing")?;
                        self.phase = if target.failed {
                            Phase::TargetDone
                        } else if target.next == target::FINAL_SEQUENCE + 1 {
                            Phase::ParentFinal
                        } else {
                            Phase::Target
                        };
                    }
                }
                Phase::ParentFinal => self.publish_parent_final()?,
                Phase::AwaitParentFinal => {
                    if self.acknowledge()? {
                        #[cfg(not(feature = "mac-graphics-interaction12"))]
                        {
                            self.phase = Phase::TargetDone;
                        }
                        #[cfg(feature = "mac-graphics-interaction12")]
                        {
                            let window = self.target.as_ref().ok_or("retirement_owner_missing")?;
                            let semantic = window
                                .semantic
                                .as_ref()
                                .ok_or("retirement_semantic_missing")?;
                            let config = retirement::Config {
                                mode: self
                                    .retirement_mode
                                    .ok_or("retirement_configuration_missing")?,
                                scope: retirement::challenge_digest(
                                    window.scope.ok_or("retirement_scope_missing")?,
                                ),
                            };
                            let tail = self.prepare_retirement_tail(config)?;
                            let drain = retirement::DrainStart {
                                config,
                                parent_digest: semantic
                                    .parent
                                    .ok_or("retirement_parent_missing")?
                                    .1,
                                final_digest: self
                                    .retirement_final_digest
                                    .ok_or("retirement_final_missing")?,
                            };
                            unsafe { retirement::publish_drain(target::BASE + PAGE, drain) }
                                .map_err(|_| "retirement_drain_publication_failed")?;
                            self.retirement_tail = Some(tail);
                            self.phase = Phase::DiagnosticTail;
                        }
                    }
                }
                #[cfg(feature = "mac-graphics-interaction12")]
                Phase::DiagnosticTail => self.publish_retirement_tail()?,
                #[cfg(feature = "mac-graphics-interaction12")]
                Phase::AwaitDiagnosticTail => {
                    if self.acknowledge()? {
                        self.phase = if self.retirement_tail.as_ref().is_some_and(|v| v.complete())
                        {
                            Phase::TargetDone
                        } else {
                            Phase::DiagnosticTail
                        };
                    }
                }
                Phase::TargetDone => {}
                #[cfg(feature = "gio-proxy-diagnostic")]
                Phase::Gio => self.service_gio()?,
                Phase::Invalid => return Err("input_export_invalidated"),
            }
            Ok(())
        })();
        if result.is_err() {
            self.phase = Phase::Invalid;
        }
        self.publish_status()?;
        result
    }
    fn begin_target_window(&mut self) -> Result<(), &'static str> {
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        {
            self.begin_target_window_with(|scope| unsafe {
                target::publish_challenge(target::BASE + PAGE, scope)
            })
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            if self.target.is_none() {
                return Ok(());
            }
            let mode = self
                .retirement_mode
                .ok_or("retirement_configuration_missing")?;
            self.begin_target_window_with(|scope| unsafe {
                retirement::publish_configured_challenge(target::BASE + PAGE, scope, mode)
            })
        }
    }
    fn begin_target_window_with(
        &mut self,
        publish: impl FnOnce(target::Scope) -> Result<(), ()>,
    ) -> Result<(), &'static str> {
        if self.target.is_none() {
            return Ok(());
        }
        let Some(witness) = self.witness else {
            return Ok(());
        };
        let Some(committed) = self.committed else {
            return Ok(());
        };
        let Some(normal) = self.normal else {
            return Ok(());
        };
        // Negative bootstrap witnesses remain transport-complete diagnostics;
        // they never open the independent actual-input window.
        if witness.stage != 8 || witness.status != 0 || !normal.complete() || normal.count != 2 {
            return Ok(());
        }
        if self.accepted != 3
            || self.ack_seq != 4
            || self.record_seq != 5
            || !committed.valid()
            || committed.nonce != witness.nonce
            || committed.domain_epoch != normal.domain_epoch
            || committed.backend != normal.backend
            || self.evidence.as_ref().is_none_or(|evidence| {
                !wire::normal_dma_bundle_matches(&normal, &committed, evidence, &witness)
            })
            || wire::activation_commit_digest(&committed) != witness.activation_commit_digest
        {
            return Err("input_target_bootstrap_scope_invalid");
        }
        let producer = unsafe { snapshot(self.grant.regions[1].start_va as usize) }
            .map_err(|_| "input_target_record_producer_invalid")?;
        let consumer = unsafe { snapshot(self.grant.regions[2].start_va as usize) }
            .map_err(|_| "input_target_record_consumer_invalid")?;
        let ring = a::ArtifactStreamSplitRingSnapshotV2::validate(
            &producer,
            &consumer,
            self.binding(a::ArtifactStreamSplitRingKindV2::Records),
        )
        .map_err(|_| "input_target_record_cursors_invalid")?;
        if ring.producer_cursor() != self.record_prod || ring.consumer_cursor() < self.record_cons {
            return Err("input_target_record_cursor_replaced");
        }
        self.record_cons = ring.consumer_cursor();
        if self.record_cons != self.record_prod {
            return Ok(());
        }
        let target = self.target.as_mut().ok_or("input_target_owner_missing")?;
        if target.scope.is_some() {
            return Err("input_target_challenge_replay");
        }
        let scope = libos_common::input_target_window::Scope {
            target_pid: libos_common::spawn_policy::DISPLAYOS_PID,
            namespace: libos_common::spawn_policy::display_bootstrap_pid_namespace_v1().raw(),
            export_generation: self.grant.export_generation,
            export_identity: self.grant.export_identity_digest,
            nonce: committed.nonce,
            domain_epoch: committed.domain_epoch,
            commit_digest: wire::activation_commit_digest(&committed),
            grant_generation: target.generation,
            pages_digest: target.pages_digest,
            address_root: 0,
            prior_host_commit: self.accepted,
            prior_record_cursor: self.record_prod,
            prior_guest_ack_cursor: self.ack_cons,
            expected_gpu: witness.cohort_members[2],
        };
        publish(scope).map_err(|_| "input_target_challenge_publish_failed")?;
        target.scope = Some(scope);
        self.phase = Phase::Target;
        Ok(())
    }
    fn publish_target_record(&mut self) -> Result<(), &'static str> {
        if self.pending.is_none() {
            let next = self
                .target
                .as_ref()
                .ok_or("input_target_owner_missing")?
                .next;
            let Some(record) = (unsafe { target::read_record(target::BASE, next) })
                .map_err(|_| "input_target_record_invalid")?
            else {
                return Ok(());
            };
            let target = self.target.as_mut().ok_or("input_target_owner_missing")?;
            let bytes = target.validate_and_retain(record)?; // original validate/encode/retain ordering
            unsafe {
                self.ring.emit_raw(KlogRawEventInput {
                    event_id: target::EVENT_ID,
                    meta: 0,
                    actor_id: k::ActorId::DiagnosticsOS as u32,
                    entity_id: libos_common::spawn_policy::DISPLAYOS_PID,
                    correlation_id: next,
                    aux: 0,
                    payload_ptr: bytes.as_ptr(),
                    payload_len: bytes.len() as u16,
                })
            }
            .map_err(|_| "input_target_emit_failed")?;
            let frozen = self
                .ring
                .freeze_current_chunk_for_artifact_snapshot()
                .ok_or("input_target_freeze_failed")?;
            self.pending = self.ring.artifact_publish_frame(
                self.descriptor.stream_id,
                wire::TARGET_PID,
                frozen.chunk_seq,
            );
        }
        if self.publish_pending_frame_with(Self::push)? {
            self.phase = Phase::AwaitTarget;
        }
        Ok(())
    }
    fn publish_parent_final(&mut self) -> Result<(), &'static str> {
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        use libos_common::input_parent_final as f;
        #[cfg(feature = "mac-graphics-interaction12")]
        use libos_common::mac_graphics_interaction_final as f;
        if self.pending.is_none() {
            let Some(receipt) = (unsafe { f::read(wire::RECEIVER_IO_BASE) })
                .map_err(|_| "input_parent_final_wire_invalid")?
            else {
                return Ok(());
            };
            let window = self.target.as_ref().ok_or("input_target_owner_missing")?;
            let bytes = window.validate_parent_final(receipt)?;
            #[cfg(feature = "mac-graphics-interaction12")]
            {
                self.retirement_final_digest = Some(retire::scope_digest(&bytes));
            }
            unsafe {
                self.ring.emit_raw(KlogRawEventInput {
                    event_id: f::EVENT_ID,
                    meta: 0,
                    actor_id: k::ActorId::DiagnosticsOS as u32,
                    entity_id: libos_common::spawn_policy::ORCHESTRATOROS_PID,
                    correlation_id: target::FINAL_SEQUENCE,
                    aux: 0,
                    payload_ptr: bytes.as_ptr(),
                    payload_len: bytes.len() as u16,
                })
            }
            .map_err(|_| "input_parent_final_emit_failed")?;
            let frozen = self
                .ring
                .freeze_current_chunk_for_artifact_snapshot()
                .ok_or("input_parent_final_freeze_failed")?;
            self.pending = self.ring.artifact_publish_frame(
                self.descriptor.stream_id,
                wire::TARGET_PID,
                frozen.chunk_seq,
            );
            if self.pending.is_none() {
                return Err("input_parent_final_frame_missing");
            }
        }
        if self.publish_pending_frame_with(Self::push)? {
            self.phase = Phase::AwaitParentFinal;
        }
        Ok(())
    }
    /// The session the receiver must announce so that this export's records
    /// name it: the export's own Kernel-issued identity.
    pub(super) fn session(&self) -> (u64, abi::proof::Digest256) {
        (
            self.grant.export_generation,
            self.grant.export_identity_digest,
        )
    }
    /// Keeps the first failure the receiver service reported; it is published
    /// as a witness once the export waits for the Root's result.
    pub(super) fn note_receiver_failure(&mut self, failure: crate::input_receiver::Failure) {
        if self.witness.is_none() && self.receiver_failure.is_none() {
            self.receiver_failure = Some(failure);
        }
    }
    fn record_receiver_failure(&mut self, seq: u64, stage: u32, detail: u32) {
        // Driver invalidation and evidence transport are separate contracts.
        // This reports an actual receiver failure, never a parent result or
        // successful operation, and does not clear/replay the pending command.
        self.witness = Some(wire::Witness {
            export_generation: self.grant.export_generation,
            export_identity: self.grant.export_identity_digest,
            stage: 1,
            status: -abi::errno::EIO as i64,
            preparation_owner: 9,
            preparation_step: stage,
            preparation_calls: seq as u32,
            preparation_detail: detail,
            receiver_pid: wire::TARGET_PID,
            rpc_commands: seq as u32,
            ..wire::Witness::default()
        });
        self.phase = Phase::Witness;
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    fn prepare_retirement_tail(
        &self,
        config: retirement::Config,
    ) -> Result<retirement::TailCollector, &'static str> {
        #[cfg(feature = "gtk-cold-search119")]
        {
            Self::prepare_cold_retirement_tail_with(config, |path, offset, out| {
                kagiroi_compat_rt::linux_fs::rootfs_read_at(path, offset, out).ok()
            })
        }
        #[cfg(not(feature = "gtk-cold-search119"))]
        {
            Ok(retirement::TailCollector::new(config))
        }
    }
    #[cfg(feature = "gtk-cold-search119")]
    fn prepare_cold_retirement_tail_with(
        config: retirement::Config,
        read: impl FnOnce(&str, usize, &mut [u8]) -> Option<usize>,
    ) -> Result<retirement::TailCollector, &'static str> {
        // ParentFinal has already been acknowledged: GTK used the trusted
        // rootfs, whose Linux FS projection is not required at service entry.
        // Acquire once before drain publication; the collector owns this run.
        retirement::TailCollector::new_cold_search(config, cold_run_with(read)?)
            .ok_or("cold_retirement_run_invalid")
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    fn publish_retirement_tail(&mut self) -> Result<(), &'static str> {
        self.publish_retirement_tail_with(|next| unsafe {
            retirement::read_tail(target::BASE, next)
        })
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    fn publish_retirement_tail_with(
        &mut self,
        mut read: impl FnMut(u64) -> Result<Option<alloc::vec::Vec<u8>>, ()>,
    ) -> Result<(), &'static str> {
        if self.pending.is_none() {
            let tail = self
                .retirement_tail
                .as_mut()
                .ok_or("retirement_tail_owner_missing")?;
            let Some(bytes) = read(tail.next()).map_err(|_| "retirement_tail_wire_invalid")? else {
                return Ok(());
            };
            tail.observe(&bytes)
                .map_err(|_| "retirement_tail_chain_invalid")?;
            let part = retirement::TailPart::decode(&bytes).ok_or("retirement_part_invalid")?;
            unsafe {
                self.ring.emit_raw(KlogRawEventInput {
                    event_id: retirement::TAIL_EVENT,
                    meta: 0,
                    actor_id: k::ActorId::DiagnosticsOS as u32,
                    entity_id: libos_common::spawn_policy::DISPLAYOS_PID,
                    correlation_id: part.sequence,
                    aux: 0,
                    payload_ptr: bytes.as_ptr(),
                    payload_len: bytes.len() as u16,
                })
            }
            .map_err(|_| "retirement_tail_emit_failed")?;
            let frozen = self
                .ring
                .freeze_current_chunk_for_artifact_snapshot()
                .ok_or("retirement_tail_freeze_failed")?;
            self.pending = self.ring.artifact_publish_frame(
                self.descriptor.stream_id,
                wire::TARGET_PID,
                frozen.chunk_seq,
            );
            if self.pending.is_none() {
                return Err("retirement_tail_frame_missing");
            }
            self.retirement_record = Some(bytes);
        }
        if self.publish_pending_frame_with(Self::push)? {
            self.phase = Phase::AwaitDiagnosticTail;
        }
        Ok(())
    }
    fn publish_status(&mut self) -> Result<(), &'static str> {
        let mut slots = [k::ArtifactStreamControlPageSlotV1::ZERO;
            k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_COUNT_V1];
        let mut occupied = 0;
        if let Some(frame) = self.pending {
            for i in 0..slots.len() {
                if self
                    .ring
                    .frozen_chunk_snapshot(i)
                    .is_some_and(|s| s.chunk_seq == frame.chunk_seq)
                {
                    slots[i] = k::ArtifactStreamControlPageSlotV1 {
                        chunk_seq: frame.chunk_seq,
                        committed_offset: frame.total_len,
                        flags: k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED,
                        event_seq_first: frame.event_seq_first,
                        event_seq_last: frame.event_seq_last,
                        payload_digest: frame.payload_digest,
                    };
                    occupied += 1;
                }
            }
        }
        let status = self.ring.artifact_stream_status();
        self.status_generation = self
            .status_generation
            .checked_add(1)
            .ok_or("input_export_status_exhausted")?;
        let dynamic = k::ArtifactStreamControlPageDynamicV1 {
            active_chunk_seq: status.active_chunk_seq,
            active_committed_offset: status.active_committed_offset,
            frozen_chunk_count: status.frozen_chunk_count as u16,
            occupied_slot_count: occupied,
            last_host_commit_seq: status.last_host_commit_seq,
            accepted_ack_progress: self.accepted,
            flags: if self.phase == Phase::Invalid {
                k::ARTIFACT_STREAM_CONTROL_PAGE_DYNAMIC_FLAG_INVALIDATED
            } else {
                0
            },
            invalidation_reason: if self.phase == Phase::Invalid { 1 } else { 0 },
            status_generation: self.status_generation,
            ..k::ArtifactStreamControlPageDynamicV1::default()
        };
        let page = self.grant.regions[5].start_va as *mut k::ArtifactStreamControlPageV1;
        let next = self
            .publication
            .checked_add(2)
            .ok_or("input_export_publication_exhausted")?;
        let seq =
            unsafe { &*core::ptr::addr_of!((*page).header.publication_seq).cast::<AtomicU64>() };
        seq.store((next - 1).to_le(), Ordering::Release);
        core::sync::atomic::fence(Ordering::SeqCst);
        unsafe {
            core::ptr::write_volatile(core::ptr::addr_of_mut!((*page).dynamic_body), dynamic);
            core::ptr::write_volatile(core::ptr::addr_of_mut!((*page).slots), slots);
        }
        core::sync::atomic::fence(Ordering::SeqCst);
        seq.store(next.to_le(), Ordering::Release);
        self.publication = next;
        Ok(())
    }
}
unsafe fn cursor(base: usize) -> &'static AtomicU64 {
    unsafe { &*((base + a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2) as *const AtomicU64) }
}
unsafe fn snapshot(base: usize) -> Result<[u8; PAGE], ()> {
    let magic = unsafe { &*(base as *const AtomicU32) }.load(Ordering::Acquire);
    if magic == 0 {
        return Err(());
    }
    let position = unsafe { cursor(base) }.load(Ordering::Acquire);
    let loss = unsafe { &*((base + a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2) as *const AtomicU32) }
        .load(Ordering::Acquire);
    let mut page = [0; PAGE];
    for (i, b) in page.iter_mut().enumerate() {
        if i >= 4
            && !(a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2
                ..a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 + 8)
                .contains(&i)
            && !(a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2
                ..a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 + 4)
                .contains(&i)
        {
            *b = unsafe { core::ptr::read_volatile((base + i) as *const u8) };
        }
    }
    page[..4].copy_from_slice(&magic.to_ne_bytes());
    page[a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2..a::ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 + 8]
        .copy_from_slice(&position.to_ne_bytes());
    page[a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2..a::ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2 + 4]
        .copy_from_slice(&loss.to_ne_bytes());
    Ok(page)
}

#[cfg(test)]
mod tests {
    #[cfg(not(feature = "mac-graphics-interaction12"))]
    #[test]
    fn exact_graphics_relay_accepts_envelope_and_rejects_other_profile() {
        use super::{decode_target_failure, target, wire};
        use abi::proof::Digest256;
        let scope = target::Scope {
            target_pid: 2,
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
            expected_gpu: wire::CohortBindingV1 {
                binding_resource: 0xf0000013,
                endpoint: 40,
                binding_generation: 1,
                hardware_domain: 3,
                purpose: abi::iommu_bootinfo::PURPOSE_DISPLAY,
                domain_generation: 1,
            },
        };
        let failure = target::Failure {
            scope,
            code: 1,
            prior_sequence: 2,
            preparation: None,
        };
        assert!(failure.valid());
        let graphics = libos_common::mac_graphics_frame::encode_failure(
            failure,
            4,
            0,
            None,
            None,
            None,
            None,
            libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::not_applicable(),
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            decode_target_failure(&graphics),
            Some((
                failure,
                Some(libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::not_applicable()),
                None,
                None
            ))
        );
        // The retired plain profile's failure wire is not a relay record.
        assert!(decode_target_failure(&failure.encode()).is_none());
        use abi::dispatch_wait as d;
        use libos_common::mac_graphics_frame as m;
        use libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1;
        let observation = d::DispatchWaitObservationV1 {
            status: d::STATUS_OBSERVED,
            source: d::SOURCE_HINT,
            wait_guard_verdict: d::GUARD_NOT_READY,
            sequence: 7,
            decision_tick: 40,
            query_tick: 41,
            wait_mask: 4,
            blocked_reason: 3,
            blocked: 1,
            ..d::DispatchWaitObservationV1::absent(4103, 41, 0)
        };
        let wait =
            GtkWaitGuardV1::from_query(4103, 9, 18, 200, &observation.encode().unwrap()).unwrap();
        let launch = m::GtkLaunchFailureV1 {
            cause: 14,
            request_seq: 9,
            request_trace: 18,
            response: Some(abi::spawn::SpawnResponseV2 {
                req_seq: 9,
                status: abi::spawn::SPAWN_RESP_STATUS_OK,
                reason: 0,
                pid: 4103,
                cap_count: 0,
            }),
        };
        let bytes = m::encode_failure(
            failure,
            0,
            0,
            None,
            None,
            Some(launch),
            None,
            wait,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            decode_target_failure(&bytes),
            Some((failure, Some(wait), None, None))
        );
        let mut record = target::Record {
            sequence: 3,
            kind: target::FAILED,
            length: bytes.len(),
            digest: target::record_digest(3, target::FAILED, &bytes),
            payload: [0; target::MAX_PAYLOAD],
        };
        record.payload[..bytes.len()].copy_from_slice(&bytes);
        let decoded = target::Record::decode(&record.encode().unwrap()).unwrap();
        assert_eq!(&decoded.payload[..decoded.length], &bytes);
        let mut window = super::TargetWindow {
            generation: 1,
            pages_digest: scope.pages_digest,
            scope: Some(scope),
            next: 3,
            record: None,
            ready: None,
            input: None,
            gpu_frame: None,
            keymap_seat: None,
            stopped: None,
            parent_closed: None,
            cpu_ack_published: false,
            failed: false,
        };
        // This tests the actual relay validator, not a serial/text projection.
        // The producer retains these same record bytes before emit/freeze.
        assert!(window.validate(&decoded).is_ok());
        assert!(window.failed);
        for case in 0..5 {
            let mut wrong = bytes;
            let at = m::FAILURE_WAIT_GUARD_OFFSET;
            match case {
                0 => wrong[at..at + 2].copy_from_slice(&1u16.to_le_bytes()),
                1 => wrong[at + 4..at + 8].copy_from_slice(&99u32.to_le_bytes()),
                2 => wrong[at + 16..at + 24].copy_from_slice(&10u64.to_le_bytes()),
                3 => wrong[at + 8..at + 12].copy_from_slice(&4104u32.to_le_bytes()),
                _ => {
                    wrong[at + libos_common::mac_graphics_gtk_surface::GtkWaitGuardV1::BYTES - 8] =
                        1
                }
            }
            assert!(decode_target_failure(&wrong).is_none(), "case {case}");
            let mut wrong_record = record;
            wrong_record.payload[..wrong.len()].copy_from_slice(&wrong);
            wrong_record.digest = target::record_digest(3, target::FAILED, &wrong);
            window.failed = false;
            assert_eq!(
                window.validate(&wrong_record),
                Err("input_target_failure_wire_invalid")
            );
            assert!(!window.failed);
        }
        let mut trailing = bytes.to_vec();
        trailing.push(0);
        assert!(decode_target_failure(&trailing).is_none());
        assert!(decode_target_failure(&bytes[..bytes.len() - 1]).is_none());
        let mut legacy = bytes;
        legacy[target::Failure::BYTES..target::Failure::BYTES + 2]
            .copy_from_slice(&5u16.to_le_bytes());
        assert!(decode_target_failure(&legacy).is_none());
        use abi::initial_image_activation as activation;
        let failure_observation = activation::FailureObservationV1 {
            outcome: activation::FailureOutcomeV1::AttemptedWithReceipt,
            request_seq: 9,
            request_trace: 18,
            target_pid: 4103,
            phase: activation::FailurePhaseV1::ActivationIncomplete,
            transaction_generation: 7,
            mirror_generation: 11,
            raw_result: 80,
            active_error_kind: 0,
            receipt: Some(activation::ReceiptV1 {
                version: 1,
                bytes: 80,
                status: 3,
                target_pid: 4103,
                error: -17,
                transaction_generation: 7,
                mirror_generation: 11,
                core: 0,
                queue_depth: 0,
                target_root: 0,
                address_space_incarnation: 0,
                address_revision: 0,
                resource_incarnation: 0,
                reserved0: 0,
            }),
        };
        let rejected = m::GtkLaunchFailureV1 {
            cause: 9,
            request_seq: 9,
            request_trace: 18,
            response: Some(abi::spawn::SpawnResponseV2 {
                req_seq: 9,
                status: 3,
                reason: 5,
                pid: 0,
                cap_count: 0,
            }),
        };
        let not_applicable = GtkWaitGuardV1::not_applicable();
        let body = m::encode_failure(
            failure,
            0,
            0,
            None,
            None,
            Some(rejected),
            None,
            not_applicable,
            None,
            Some(failure_observation),
        )
        .unwrap();
        assert_eq!(
            decode_target_failure(&body),
            Some((
                failure,
                Some(not_applicable),
                None,
                Some(failure_observation)
            ))
        );
        let mut record = record;
        record.length = body.len();
        record.payload.fill(0);
        record.payload[..body.len()].copy_from_slice(&body);
        record.digest = target::record_digest(3, target::FAILED, &body);
        let decoded = target::Record::decode(&record.encode().unwrap()).unwrap();
        assert_eq!(&decoded.payload[..decoded.length], &body);
        window.failed = false;
        window.validate(&decoded).unwrap();
        assert!(window.failed);
        for offset in [0, 2, 4, 8, 16, 24, 28, 32, 40, 48, 56, 60, 72, 80, 88, 136] {
            let mut bad = record;
            bad.payload[m::FAILURE_ACTIVATION_OFFSET + offset] ^= 0x80;
            bad.digest = target::record_digest(3, target::FAILED, &bad.payload[..bad.length]);
            window.failed = false;
            assert_eq!(
                window.validate(&bad),
                Err("input_target_failure_wire_invalid")
            );
            assert!(!window.failed);
        }
    }
    #[test]
    fn ready_drain_fairness_pending_and_error_prefix_are_bounded() {
        let mut calls = 0;
        super::drain_ready_steps(|| {
            calls += 1;
            Ok(true)
        })
        .unwrap();
        assert_eq!(calls, super::READY_SERVICE_STEPS);
        calls = 0;
        super::drain_ready_steps(|| {
            calls += 1;
            Ok(false)
        })
        .unwrap();
        assert_eq!(calls, 1);
        calls = 0;
        assert_eq!(
            super::drain_ready_steps(|| {
                calls += 1;
                if calls == 3 {
                    Err("fixture_error")
                } else {
                    Ok(true)
                }
            }),
            Err("fixture_error")
        );
        assert_eq!(calls, 3);
    }
    #[test]
    fn input_counter_uses_nanoseconds_and_marks_zero_or_overflow_unavailable() {
        assert_eq!(
            super::input_counter_nanoseconds(125_000_000, 62_500_000),
            Some(2_000_000_000)
        );
        assert_eq!(super::input_counter_nanoseconds(1, 62_500_000), Some(16));
        for (counter, frequency) in [(0, 62_500_000), (1, 0), (u64::MAX, 1), (1, u64::MAX)] {
            assert_eq!(super::input_counter_nanoseconds(counter, frequency), None);
        }
        // No monotonic clamp: the host diagnostic must retain and invalidate
        // a backwards sample rather than disguise it as a healthy clock.
        assert!(
            super::input_counter_nanoseconds(9, 1_000_000).unwrap()
                < super::input_counter_nanoseconds(10, 1_000_000).unwrap()
        );
    }
    use super::*;
    use std::boxed::Box;
    #[repr(align(4096))]
    struct Page([u8; PAGE]);
    struct Fixture {
        pages: [Box<Page>; 6],
        frozen: Box<KlogAlignedBuffer<524288>>,
        active: Box<KlogAlignedBuffer<CHUNK>>,
        grant: Grant,
    }
    impl Fixture {
        fn new() -> Self {
            let mut pages = core::array::from_fn(|_| Box::new(Page([0; PAGE])));
            let mut frozen = Box::new(KlogAlignedBuffer::zeroed());
            let request = wire::request();
            let mut grant = Grant {
                target_full_pid: wire::TARGET_PID,
                export_generation: 7,
                export_identity_digest: abi::proof::Digest256::from_bytes([3; 32]),
                ..Grant::default()
            };
            for i in 0..7 {
                grant.regions[i] =
                    abi::initial_image_export::InitialImageExportRegionProjectionV1 {
                        index: i as u16,
                        writer_domain: request.regions[i].writer_domain,
                        guest_perms: request.regions[i].guest_perms,
                        byte_len: request.regions[i].byte_len,
                        page_count: (request.regions[i].byte_len / 4096) as u32,
                        start_va: if i == 0 {
                            frozen.as_mut_slice().as_mut_ptr() as u64
                        } else if i < 7 {
                            pages[i - 1].0.as_mut_ptr() as u64
                        } else {
                            0
                        },
                        physical_base: 0x500000 + i as u64 * 0x100000,
                        ..abi::initial_image_export::InitialImageExportRegionProjectionV1::default()
                    };
            }
            grant.mapping_receipt.lease_id = 1;
            grant.mapping_receipt.address_space_incarnation = 2;
            grant.mapping_receipt.mapping_epoch = 3;
            grant.mapping_receipt.receipt_digest = abi::proof::Digest256::from_bytes([4; 32]);
            Self {
                pages,
                frozen,
                active: Box::new(KlogAlignedBuffer::zeroed()),
                grant,
            }
        }
        fn host_initialize(&mut self) {
            for (index, kind, producer) in [
                (2, a::ArtifactStreamSplitRingKindV2::Records, false),
                (3, a::ArtifactStreamSplitRingKindV2::Acknowledgements, true),
            ] {
                let binding = a::ArtifactStreamSplitRingBindingV2 {
                    kind,
                    export_generation: 7,
                    export_identity_digest: self.grant.export_identity_digest,
                };
                if producer {
                    a::init_split_ring_producer_page_v2(&mut self.pages[index - 1].0, binding)
                } else {
                    a::init_split_ring_consumer_page_v2(&mut self.pages[index - 1].0, binding)
                }
                .unwrap();
                if index == libos_common::gio_probe_transport::HOST_CONTROL_REGION
                    && cfg!(feature = "gio-proxy-diagnostic")
                {
                    libos_common::gio_probe_transport::initialize_host_record_consumer(
                        &mut self.pages[index - 1].0,
                        binding,
                    )
                    .unwrap();
                }
            }
        }
        fn host_ack(&mut self, p: &Producer<'_>, mut ack: k::ArtifactAckV1, bad: bool) {
            if bad {
                ack.payload_digest.0[0] ^= 1;
            }
            let binding = p.binding(a::ArtifactStreamSplitRingKindV2::Acknowledgements);
            let snapshot = a::ArtifactStreamSplitRingSnapshotV2::validate(
                &self.pages[2].0,
                &self.pages[3].0,
                binding,
            )
            .unwrap();
            #[cfg(feature = "mac-graphics-interaction12")]
            let record = if p.phase == Phase::AwaitWitness && p.ack_seq == 3 {
                a::ArtifactStreamSplitRecordBytesV2::configured_ack(
                    p.ack_seq,
                    &ack,
                    retire::Mode::Timed,
                )
            } else {
                a::ArtifactStreamSplitRecordBytesV2::ack(p.ack_seq, &ack)
            };
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            let record = a::ArtifactStreamSplitRecordBytesV2::ack(p.ack_seq, &ack);
            let next = snapshot.producer_cursor_after(&record).unwrap();
            for (offset, bytes) in snapshot.record_writes(&record).unwrap() {
                self.pages[2].0[offset..offset + bytes.len()].copy_from_slice(&bytes);
            }
            unsafe { cursor(self.grant.regions[3].start_va as usize) }
                .store(next.to_le(), Ordering::Release);
            unsafe { cursor(self.grant.regions[2].start_va as usize) }
                .store(p.record_prod.to_le(), Ordering::Release);
        }
    }
    #[test]
    fn frozen_slot_is_visible_before_the_frame_record_cursor_is_released() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        f.host_initialize();
        p.service_once().unwrap();
        p.freeze(1).unwrap();
        let before = p.record_prod;
        let frame = p.pending.unwrap();
        p.publish_pending_frame_with(|producer, record| {
            assert_eq!(
                u64::from_le(
                    unsafe { cursor(grant.regions[1].start_va as usize) }.load(Ordering::Acquire)
                ),
                before
            );
            let page = unsafe {
                core::ptr::read_volatile(
                    grant.regions[5].start_va as *const k::ArtifactStreamControlPageV1,
                )
            };
            assert_eq!(page.header.publication_seq % 2, 0);
            assert_eq!(
                page.slots
                    .iter()
                    .filter(
                        |slot| slot.flags == k::ARTIFACT_STREAM_CONTROL_PAGE_SLOT_FLAG_OCCUPIED
                            && slot.chunk_seq == frame.chunk_seq
                            && slot.payload_digest == frame.payload_digest
                            && slot.committed_offset == frame.total_len
                    )
                    .count(),
                1
            );
            producer.push(record)
        })
        .unwrap();
        assert!(p.record_prod > before);
    }
    #[test]
    fn public_service_drains_ready_steps_but_waits_for_actual_ack_without_duplicate() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        p.service().unwrap();
        assert_eq!(p.phase, Phase::Descriptor);
        assert_eq!(p.record_prod, 0);
        f.host_initialize();
        p.service().unwrap();
        assert_eq!(p.phase, Phase::AwaitFirst);
        let first = p.pending.unwrap();
        let before = (p.record_prod, p.record_seq, p.ack_cons, p.accepted);
        for _ in 0..3 {
            p.service().unwrap();
        }
        assert_eq!(
            (p.record_prod, p.record_seq, p.ack_cons, p.accepted),
            before
        );
        assert_eq!(p.pending.unwrap().payload_digest, first.payload_digest);
        assert_eq!(p.pending.unwrap().chunk_seq, first.chunk_seq);
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: first.stream_id,
                producer_id: first.producer_id,
                chunk_seq: 0,
                committed_offset: first.total_len,
                payload_digest: first.payload_digest,
                host_commit_seq: 1,
            },
            false,
        );
        p.service().unwrap();
        assert_eq!(p.phase, Phase::AwaitSecond);
        assert_eq!(p.accepted, 1);
        assert_eq!(p.pending.unwrap().chunk_seq, 1);
        let before = (p.record_prod, p.record_seq, p.ack_cons, p.accepted);
        p.service().unwrap();
        assert_eq!(
            (p.record_prod, p.record_seq, p.ack_cons, p.accepted),
            before
        );
        p.phase = Phase::WaitWitness;
        let empty_mailbox = Page([0; PAGE]);
        p.mailbox = Some(empty_mailbox.0.as_ptr() as usize);
        p.service().unwrap();
        assert_eq!(p.phase, Phase::WaitWitness);
        assert_eq!(
            (p.record_prod, p.record_seq, p.ack_cons, p.accepted),
            before
        );
    }
    #[test]
    fn export_only_observes_the_receiver_session_and_reports_its_first_failure_once() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        // The receiver announces the session; the export names the same one.
        assert_eq!(
            p.session(),
            (grant.export_generation, grant.export_identity_digest)
        );
        let mailbox = [Page([0; PAGE]), Page([0; PAGE])];
        p.mailbox = Some(mailbox[0].0.as_ptr() as usize);
        f.host_initialize();
        for chunk_seq in 0..2 {
            p.service().unwrap();
            let frame = p.pending.unwrap();
            assert_eq!(frame.chunk_seq, chunk_seq);
            f.host_ack(
                &p,
                k::ArtifactAckV1 {
                    stream_id: frame.stream_id,
                    producer_id: frame.producer_id,
                    chunk_seq,
                    committed_offset: frame.total_len,
                    payload_digest: frame.payload_digest,
                    host_commit_seq: chunk_seq + 1,
                },
                false,
            );
        }
        // A failure reported before the export waits for the result is kept.
        let first = crate::input_receiver::Failure {
            sequence: 5,
            stage: 3,
            detail: 4,
        };
        p.note_receiver_failure(first);
        p.note_receiver_failure(crate::input_receiver::Failure {
            sequence: 6,
            stage: 4,
            detail: 0,
        });
        p.service().unwrap();
        // The export wrote nothing to the receiver's pages: no ready record.
        assert!(mailbox.iter().all(|page| page.0.iter().all(|b| *b == 0)));
        let witness = p.witness.unwrap();
        assert_eq!(witness.status, -abi::errno::EIO as i64);
        assert_eq!(
            (
                witness.preparation_owner,
                witness.preparation_step,
                witness.preparation_calls,
                witness.preparation_detail
            ),
            (9, 3, 5, 4)
        );
        assert!(p.receiver_failure.is_none());
        let published = (p.record_prod, p.record_seq);
        // Reported again on every later turn; published once.
        p.note_receiver_failure(first);
        p.service().unwrap();
        assert!(p.receiver_failure.is_none());
        assert_eq!((p.record_prod, p.record_seq), published);
        assert_eq!(p.witness, Some(witness));
    }
    #[test]
    fn public_drain_corrupt_ack_stops_and_keeps_invalid_payload_prefix() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        f.host_initialize();
        p.service().unwrap();
        let frame = p.pending.unwrap();
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: frame.stream_id,
                producer_id: frame.producer_id,
                chunk_seq: 0,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: 1,
            },
            true,
        );
        assert!(p.service().is_err());
        assert_eq!(p.phase, Phase::Invalid);
        assert_eq!(p.accepted, 0);
        assert_eq!(p.ack_cons, 0);
        assert_eq!(p.pending.unwrap().payload_digest, frame.payload_digest);
        assert_eq!(p.pending.unwrap().chunk_seq, frame.chunk_seq);
        let record = p.record_prod;
        assert!(p.service().is_err());
        assert_eq!(p.record_prod, record);
    }
    #[test]
    fn actual_adapter_methods_publish_only_local_pages_and_wait_for_each_host_ack() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        // Owned host fixture pages, not a Kernel grant or live guest proof.
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        assert!(f.pages[1].0.iter().all(|b| *b == 0));
        assert!(f.pages[2].0.iter().all(|b| *b == 0));
        assert!(f.pages[5].0.iter().all(|b| *b == 0));
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::Descriptor);
        f.host_initialize();
        p.service_once().unwrap();
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::AwaitFirst);
        let frame = p.pending.unwrap();
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::AwaitFirst);
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: frame.stream_id,
                producer_id: frame.producer_id,
                chunk_seq: 0,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: 1,
            },
            false,
        );
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::Second);
        assert_eq!(p.accepted, 1);
        p.service_once().unwrap();
        let frame = p.pending.unwrap();
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: frame.stream_id,
                producer_id: frame.producer_id,
                chunk_seq: 1,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: 2,
            },
            false,
        );
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::Done);
        assert_eq!(p.accepted, 2);
        p.record_receiver_failure(5, 3, 4);
        assert_eq!(p.phase, Phase::Witness);
        assert_eq!(p.witness.unwrap().preparation_owner, 9);
        assert!(!p.witness.unwrap().receiver_read_performed);
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::AwaitWitness);
        let frame = p.pending.unwrap();
        assert_eq!(frame.chunk_seq, 2);
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: frame.stream_id,
                producer_id: frame.producer_id,
                chunk_seq: 2,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: 3,
            },
            false,
        );
        p.service_once().unwrap();
        assert_eq!(p.phase, Phase::Done);
        assert_eq!(p.accepted, 3);
        assert!(f.pages[5].0.iter().all(|b| *b == 0));
        assert!(f.frozen.as_slice().len() == 524288);
    }
    // Same builds that own a target window (`start`): GIO never creates
    // one, and its Records consumer page carries the GIO host sidecar, which
    // the ordinary V2 zero-tail check of this window rightly refuses.
    #[cfg(not(any(
        feature = "mac-graphics-interaction12",
        feature = "gio-proxy-diagnostic"
    )))]
    #[test]
    fn target_challenge_uses_actual_split_consumer_after_third_ack_without_reset() {
        use abi::iommu_activation::{CommitReceipt, NormalDmaAudit, NormalDmaRecord};
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        f.host_initialize();
        p.service_once().unwrap(); // descriptor is retained in the same record ring
        let evidence = abi::iommu_activation::Evidence {
            nonce: 17,
            backend: 1,
            owner_pid: 1,
            root_resource: 0xf0000001,
            root_incarnation: 9,
            binding_count: 3,
            endpoint_count: 3,
            mapping_count: 3,
            retired_mappings: 3,
            device_count: 3,
            retired_devices: 3,
            inventory_digest: [1; 32],
            expected_binding_digest: [2; 32],
            command_acknowledged_route_model_digest: [3; 32],
            map_terminal_digest: [4; 32],
            device_terminal_digest: [5; 32],
            positive_ram_before_digest: [6; 32],
            positive_ram_after_digest: [7; 32],
            denied_audits_digest: [8; 32],
            positive_count: 2,
            denied_count: 1,
            first_command: 2,
            last_command: 10,
            next_command: 11,
            rejection_count: 6,
            rejection_mask: 63,
            rejection_audit_digest: [9; 32],
        };
        assert!(evidence.valid());
        let committed = CommitReceipt {
            nonce: 17,
            backend: 1,
            domain_epoch: 17,
            evidence_digest: wire::activation_evidence_digest(&evidence).0,
            final_journal_digest: [4; 32],
        };
        let mut normal = NormalDmaAudit {
            nonce: 17,
            backend: 1,
            domain_epoch: 17,
            count: 2,
            owner_pid: 1,
            root_resource: 0xf0000001,
            ..Default::default()
        };
        for i in 0..2 {
            normal.records[i] = NormalDmaRecord {
                binding_resource: 0xf0000002 + i as u32,
                owner_pid: 1,
                domain: 1 + i as u32,
                page_count: 4,
                binding_incarnation: 10 + i as u64,
                domain_generation: 20 + i as u64,
                mapping_generation: 30 + i as u64,
                iova: 0x100000 + i as u64 * 0x4000,
                pfn: 0x100 + i as u64 * 4,
                map_sequence: 11 + i as u64,
                unmap_sequence: 13 + i as u64,
                dma_resource: 0x40000001 + i as u32,
                facts: 15,
                map_digest: [3; 32],
                unmap_digest: [4; 32],
            };
        }
        assert!(normal.complete());
        p.witness = Some(wire::Witness {
            stage: 8,
            nonce: committed.nonce,
            backend: committed.backend,
            activation_evidence_digest: wire::activation_evidence_digest(&evidence),
            normal_dma_digest: wire::normal_dma_digest(&normal),
            cohort_members: core::array::from_fn(|i| wire::CohortBindingV1 {
                binding_resource: 0xf0000002 + i as u32,
                endpoint: 24 + i as u32 * 8,
                binding_generation: 10 + i as u64,
                hardware_domain: 1 + i as u32,
                domain_generation: 20 + i as u64,
                purpose: if i < 2 {
                    abi::iommu_bootinfo::PURPOSE_INPUT
                } else {
                    abi::iommu_bootinfo::PURPOSE_DISPLAY
                },
            }),
            activation_commit_digest: wire::activation_commit_digest(&committed),
            ..Default::default()
        });
        p.evidence = Some(evidence);
        p.committed = Some(committed);
        p.normal = Some(normal);
        p.target = Some(TargetWindow {
            generation: 1,
            pages_digest: abi::proof::Digest256([6; 32]),
            scope: None,
            next: 1,
            record: None,
            ready: None,
            input: None,
            gpu_frame: None,
            keymap_seat: None,
            stopped: None,
            parent_closed: None,
            cpu_ack_published: false,
            failed: false,
        });
        for chunk in 0..3 {
            p.freeze(chunk as u16 + 1).unwrap();
            p.publish_pending_frame_with(Producer::push).unwrap();
            let frame = p.pending.unwrap();
            f.host_ack(
                &p,
                k::ArtifactAckV1 {
                    stream_id: frame.stream_id,
                    producer_id: frame.producer_id,
                    chunk_seq: chunk,
                    committed_offset: frame.total_len,
                    payload_digest: frame.payload_digest,
                    host_commit_seq: chunk + 1,
                },
                false,
            );
            if chunk == 2 {
                assert_eq!(
                    p.begin_target_window_with(|_| panic!("third ACK not consumed")),
                    Err("input_target_bootstrap_scope_invalid")
                );
                assert!(p.pending.is_some());
            }
            assert_eq!(p.acknowledge(), Ok(true));
        }
        let before = (
            p.record_seq,
            p.record_prod,
            p.ack_seq,
            p.ack_cons,
            p.accepted,
        );
        assert_eq!((p.record_seq, p.ack_seq, p.accepted), (5, 4, 3));
        let mut control = Box::new(Page([0; PAGE]));
        let base = control.0.as_mut_ptr() as usize;
        p.begin_target_window_with(|scope| unsafe { target::publish_challenge(base, scope) })
            .unwrap();
        let scope = unsafe { target::read_challenge(base) }.unwrap().unwrap();
        assert_eq!(p.phase, Phase::Target);
        assert_eq!(scope.prior_record_cursor, p.record_prod);
        assert_eq!(scope.prior_guest_ack_cursor, p.ack_cons);
        assert_eq!(scope.prior_host_commit, 3);
        assert_eq!(
            before,
            (
                p.record_seq,
                p.record_prod,
                p.ack_seq,
                p.ack_cons,
                p.accepted
            )
        );
        assert_eq!(p.target.as_ref().unwrap().scope, Some(scope));
        assert_eq!(
            p.begin_target_window_with(|_| panic!("challenge replay")),
            Err("input_target_challenge_replay")
        );
    }
    #[test]
    fn corrupt_ack_invalidates_without_advancing_guest_cursor_or_releasing_payload() {
        let mut f = Fixture::new();
        let grant = f.grant;
        let d = wire::descriptor(&grant, 0x60000001, 0xd0000001, 0xd0000002);
        let buffer =
            unsafe { core::slice::from_raw_parts_mut(f.active.as_mut_slice().as_mut_ptr(), CHUNK) };
        let mut p = unsafe { Producer::new(grant, d, buffer) }.unwrap();
        f.host_initialize();
        p.service_once().unwrap();
        p.service_once().unwrap();
        let frame = p.pending.unwrap();
        f.host_ack(
            &p,
            k::ArtifactAckV1 {
                stream_id: frame.stream_id,
                producer_id: frame.producer_id,
                chunk_seq: 0,
                committed_offset: frame.total_len,
                payload_digest: frame.payload_digest,
                host_commit_seq: 1,
            },
            true,
        );
        assert!(p.service_once().is_err());
        assert_eq!(p.phase, Phase::Invalid);
        assert_eq!(p.accepted, 0);
        assert_eq!(p.ack_cons, 0);
        assert!(p.pending.is_some());
        assert!(p.service_once().is_err());
    }
}
