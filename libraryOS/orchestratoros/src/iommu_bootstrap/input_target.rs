//! Root's actual allocation/Proc retention and input-window ordering gate.
//! Mailbox data never replaces the existing Kernel Binding/MMIO/DMA checks.
//!
//! The window orders an observer session against the parent's retirement: a
//! session that opened must have its stop record acknowledged before the
//! parent retires, and its final record acknowledged before the sources
//! close. A target that published nothing has no session to order; its
//! retirement follows the Kernel-observed stop request alone (`Unobserved`).
use abi::{input_lifecycle::InputLifecycleGrantV1, proof::Digest256};
use core::sync::atomic::{AtomicU64, Ordering};
use libos_common::input_parent_service_diagnostic::{self as diagnostic, Attempt, Stage as S};
use libos_common::input_target_window as w;
use spin::Mutex;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type TargetRecord = w::Record;
#[cfg(feature = "mac-graphics-interaction12")]
type TargetRecord = libos_common::mac_graphics_interaction_transport::RecordV1;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type FinalReceipt = libos_common::input_parent_final::Receipt;
#[cfg(feature = "mac-graphics-interaction12")]
type FinalReceipt = libos_common::mac_graphics_interaction_final::Receipt;
#[cfg(not(feature = "mac-graphics-interaction12"))]
type StopRecord = w::ValidatedStoppedRecordV1;
#[cfg(feature = "mac-graphics-interaction12")]
struct StopRecord {
    payload: libos_common::mac_graphics_interaction_stopped::InteractionGpuStoppedV1,
    digest: Digest256,
}
#[cfg(feature = "mac-graphics-interaction12")]
impl StopRecord {
    fn decode(mode: w::ExpectedStoppedMode, record: &TargetRecord) -> Option<Self> {
        use libos_common::mac_graphics_interaction_transport as t;
        if mode != w::ExpectedStoppedMode::Virgl
            || record.kind != t::STOPPED
            || record.sequence != t::STOPPED_SEQUENCE
            || record.encode().is_none()
        {
            return None;
        }
        Some(Self {
            payload:
                libos_common::mac_graphics_interaction_stopped::InteractionGpuStoppedV1::decode(
                    &record.payload[..record.length],
                )?,
            digest: record.digest,
        })
    }
    fn base(&self) -> &w::Stopped {
        &self.payload.physical
    }
    fn full_digest(&self) -> Digest256 {
        self.digest
    }
}
const STOP_SEQUENCE: u64 = if cfg!(feature = "mac-graphics-interaction12") {
    38
} else {
    w::STOPPED_SEQUENCE
};
const FINAL_SEQUENCE: u64 = if cfg!(feature = "mac-graphics-interaction12") {
    39
} else {
    w::FINAL_SEQUENCE
};

const BASE: usize = 0x0000_0003_7600_0000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Prepared,
    Mapping,
    Mapped,
    Bound,
    StopAcked,
    Final,
    /// The target requested retirement without ever opening a session.
    Unobserved,
    Withdrawn,
    Unknown,
}
struct State {
    phase: Phase,
    pending: Option<usize>,
    mapped: u32,
    target: Option<ioos::proc::ProcCap>,
    stopped: Option<StopRecord>,
    final_receipt_published: bool,
    #[cfg(feature = "mac-graphics-interaction12")]
    first_frame_resolved: bool,
    #[cfg(feature = "mac-graphics-interaction12")]
    final_binding: Option<(Digest256, Digest256)>,
}
pub(crate) struct InputTargetOwner {
    // Allocation and Root escrow last for the NativeResources/root lifetime.
    // The target's grant/Proc and final window have a separate exact lifetime.
    lease: crate::bootinfo_lite::NativeInputEvidenceLease,
    state: Mutex<State>,
    expected_mode: w::ExpectedStoppedMode,
}
impl InputTargetOwner {
    pub(crate) fn new(
        lease: crate::bootinfo_lite::NativeInputEvidenceLease,
        expected_mode: w::ExpectedStoppedMode,
    ) -> Self {
        Self {
            lease,
            expected_mode,
            state: Mutex::new(State {
                phase: Phase::Prepared,
                pending: None,
                mapped: 0,
                target: None,
                stopped: None,
                final_receipt_published: false,
                #[cfg(feature = "mac-graphics-interaction12")]
                first_frame_resolved: false,
                #[cfg(feature = "mac-graphics-interaction12")]
                final_binding: None,
            }),
        }
    }
    /// The caller installs this owner before invoking the first map callback.
    pub(crate) fn map_native(&self) -> libos_common::Result<()> {
        {
            let mut state = self.state.lock();
            if state.phase != Phase::Prepared {
                return Err(libos_common::Error::PermissionDenied);
            }
            state.phase = Phase::Mapping;
        }
        for slot in 0..2 {
            self.state.lock().pending = Some(slot);
            if kagiroi_compat_rt::exo_page_map_rootless(
                &self.lease.pages[slot],
                BASE + slot * 4096,
                libos_common::cap::Perm::R,
            )
            .is_err()
            {
                self.state.lock().phase = Phase::Unknown;
                return Err(libos_common::Error::PermissionDenied);
            }
            let mut state = self.state.lock();
            state.mapped |= 1 << slot;
            state.pending = None;
        }
        let mut state = self.state.lock();
        // Diagnostics may already have published its challenge. Root never
        // initializes or writes either peer's producer page.
        if unsafe { sequence(BASE) } != 0 {
            state.phase = Phase::Unknown;
            return Err(libos_common::Error::PermissionDenied);
        }
        state.phase = Phase::Mapped;
        Ok(())
    }
    pub(crate) fn prepared(&self) -> bool {
        let state = self.state.lock();
        state.phase == Phase::Mapped && state.mapped == 3 && state.pending.is_none()
    }
    pub(crate) fn bind_created(&self, target: &ioos::proc::ProcCap) -> libos_common::Result<()> {
        let mut state = self.state.lock();
        if state.phase != Phase::Mapped
            || state.target.is_some()
            || target.pid() != libos_common::spawn_policy::DISPLAYOS_PID
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        state.target = Some(target.clone());
        state.phase = Phase::Bound;
        Ok(())
    }
    pub(crate) fn withdraw_before_publish(&self) -> libos_common::Result<()> {
        let mut state = self.state.lock();
        if !matches!(state.phase, Phase::Mapped | Phase::Bound)
            || state.pending.is_some()
            || unsafe { sequence(BASE) } != 0
        {
            state.phase = Phase::Unknown;
            return Err(libos_common::Error::PermissionDenied);
        }
        state.phase = Phase::Withdrawn;
        Ok(())
    }
    pub(crate) fn withdrawn(&self) -> bool {
        self.state.lock().phase == Phase::Withdrawn
    }
    pub(crate) fn stop_acked(
        &self,
        projection: &super::EndpointProjectionOwner,
        grant: InputLifecycleGrantV1,
        attempt: &Attempt<'_>,
    ) -> libos_common::Result<bool> {
        stop_acked_with(
            &self.state,
            self.lease.generation,
            self.lease.pages_digest,
            self.expected_mode,
            grant,
            &mut NativeWindowIo {
                projection: Some(projection),
            },
            attempt,
        )
    }
    /// The target has published nothing, so no session orders its retirement.
    pub(crate) fn session_absent(&self) -> bool {
        session_absent_with(&self.state, &mut NativeWindowIo { projection: None })
    }
    /// Called once the target's stop request was observed: fix that the
    /// retirement ran without a session. A record published in between is a
    /// session the gate did not order, and fails closed.
    pub(crate) fn close_unobserved(&self) -> libos_common::Result<()> {
        close_unobserved_with(&self.state, &mut NativeWindowIo { projection: None })
    }
    /// Called only after the actual parent protocol reached Completed.
    pub(crate) fn final_acked(&self, grant: InputLifecycleGrantV1, attempt: &Attempt<'_>) -> bool {
        final_acked_with(
            &self.state,
            grant,
            &mut NativeWindowIo { projection: None },
            attempt,
        )
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    pub(crate) fn retirement_config(
        &self,
    ) -> Option<libos_common::control_retirement_transport::Config> {
        use libos_common::control_retirement_transport as t;
        let state = self.state.lock();
        if !matches!(state.phase, Phase::Bound | Phase::StopAcked | Phase::Final)
            || state.mapped != 3
        {
            return None;
        }
        let (scope, config) = unsafe { t::read_configured_challenge(BASE + 4096) }
            .ok()
            .flatten()?;
        (scope.grant_generation == self.lease.generation
            && scope.pages_digest == self.lease.pages_digest)
            .then_some(config)
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    pub(crate) fn retirement_drain(
        &self,
    ) -> Option<libos_common::control_retirement_transport::DrainStart> {
        use libos_common::control_retirement_transport as t;
        let state = self.state.lock();
        if state.phase != Phase::Final || !state.final_receipt_published {
            return None;
        }
        let (parent, final_bytes) = state.final_binding?;
        let drain = unsafe { t::read_drain(BASE + 4096) }.ok().flatten()?;
        (drain.parent_digest == parent && drain.final_digest == final_bytes).then_some(drain)
    }
    #[cfg(feature = "mac-graphics-interaction12")]
    pub(crate) fn observe_initial_frame(&self) {
        observe_first_frame(
            &self.state,
            self.lease.generation,
            self.lease.pages_digest,
            &mut NativeWindowIo { projection: None },
        );
    }
}
unsafe fn sequence(base: usize) -> u64 {
    unsafe { (&*(base as *const AtomicU64)).load(Ordering::Acquire) }
}

/// Only I/O is substituted by native tests; stop/final decisions are identical.
trait WindowIo {
    fn sequence(&mut self) -> u64;
    fn root_authority(
        &mut self,
        target: Option<&ioos::proc::ProcCap>,
    ) -> libos_common::Result<abi::capability::CapToken>;
    fn projected_incarnation(
        &mut self,
        root: abi::capability::CapToken,
    ) -> libos_common::Result<u64>;
    fn read_record(&mut self, sequence: u64) -> Result<Option<TargetRecord>, ()>;
    fn read_challenge(&mut self) -> Result<Option<w::Scope>, ()>;
    fn read_ack(&mut self, sequence: u64) -> Result<Option<(u64, Digest256)>, ()>;
    fn read_ack_consumed(&mut self, sequence: u64) -> Result<bool, ()>;
    fn publish_final(&mut self, receipt: FinalReceipt) -> Result<(), ()>;
}
struct NativeWindowIo<'a> {
    projection: Option<&'a super::EndpointProjectionOwner>,
}
#[cfg(feature = "mac-graphics-interaction12")]
fn observe_first_frame(
    state_cell: &Mutex<State>,
    generation: u64,
    pages: Digest256,
    io: &mut impl WindowIo,
) {
    use crate::spawn_server::startup_wait_observation as observer;
    let mut state = state_cell.lock();
    if state.phase != Phase::Bound || state.first_frame_resolved {
        return;
    }
    let sequence = io.sequence();
    if sequence < 3 {
        return;
    }
    // A release marker moving beyond the initial held slot means that Root
    // missed it. A concurrent/incomplete read is also a measurement miss,
    // never a parent-retirement failure or permission to read another frame.
    if sequence != 3 {
        let frozen = crate::spawn_server::retirement_observation::first_frame_observed(None);
        observer::missed_first_frame();
        if frozen {
            crate::spawn_server::retirement_observation::publish_frozen_snapshot();
        }
        state.first_frame_resolved = true;
        return;
    }
    let value = io.read_record(3).ok().flatten().and_then(|record| {
        if record.kind != w::FRAME {
            return None;
        }
        let frame = libos_common::mac_graphics_interaction_gpu::InteractionGpuFrameV1::decode(
            &record.payload[..record.length],
        )?;
        let e = frame.evidence;
        (e.ordinal == 1 && e.scope.grant_generation == generation && e.scope.pages_digest == pages)
            .then_some((e.gtk, record.digest))
    });
    let frozen =
        crate::spawn_server::retirement_observation::first_frame_observed(value.map(|(g, _)| {
            libos_common::control_retirement_probe::StartupBinding {
                pid: g.pid,
                request_sequence: g.request_seq,
                trace: g.request_trace,
            }
        }));
    if let Some((gtk, digest)) = value {
        let observed = libos_common::mac_graphics_physical_clock::sample_ms();
        if observer::freeze_first_frame(
            gtk.pid,
            gtk.request_seq,
            gtk.request_trace,
            digest.0,
            observed,
        )
        .is_none()
        {
            observer::missed_first_frame();
        }
    } else {
        observer::missed_first_frame();
    }
    if frozen {
        crate::spawn_server::retirement_observation::publish_frozen_snapshot();
    }
    state.first_frame_resolved = true;
}
impl WindowIo for NativeWindowIo<'_> {
    fn sequence(&mut self) -> u64 {
        unsafe { sequence(BASE) }
    }
    fn root_authority(
        &mut self,
        target: Option<&ioos::proc::ProcCap>,
    ) -> libos_common::Result<abi::capability::CapToken> {
        Ok(*target
            .ok_or(libos_common::Error::PermissionDenied)?
            .root_authority())
    }
    fn projected_incarnation(
        &mut self,
        root: abi::capability::CapToken,
    ) -> libos_common::Result<u64> {
        self.projection
            .ok_or(libos_common::Error::PermissionDenied)?
            .projected_incarnation(root)
            .map_err(|_| libos_common::Error::PermissionDenied)
    }
    fn read_record(&mut self, sequence: u64) -> Result<Option<TargetRecord>, ()> {
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        {
            unsafe { w::read_record(BASE, sequence) }
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            unsafe { libos_common::mac_graphics_interaction_transport::read_record(BASE, sequence) }
        }
    }
    fn read_challenge(&mut self) -> Result<Option<w::Scope>, ()> {
        unsafe { w::read_challenge(BASE + 4096) }
    }
    fn read_ack(&mut self, sequence: u64) -> Result<Option<(u64, Digest256)>, ()> {
        unsafe { w::read_ack(BASE + 4096, sequence) }
    }
    fn read_ack_consumed(&mut self, sequence: u64) -> Result<bool, ()> {
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        {
            unsafe { w::read_ack_consumed(BASE, sequence) }
        }
        #[cfg(feature = "mac-graphics-interaction12")]
        {
            unsafe {
                libos_common::mac_graphics_interaction_transport::read_ack_consumed(BASE, sequence)
            }
        }
    }
    fn publish_final(&mut self, receipt: FinalReceipt) -> Result<(), ()> {
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        {
            super::endpoint_witness::publish_parent_final(receipt)
        }
        #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
        {
            let _ = receipt;
            Err(())
        }
    }
}

// These values come from the same already-held window, not an identity query.
fn note_window(state: &State, attempt: &Attempt<'_>) {
    let phase = match state.phase {
        Phase::Prepared => 1,
        Phase::Mapping => 2,
        Phase::Mapped => 3,
        Phase::Bound => 4,
        Phase::StopAcked => 5,
        Phase::Final => 6,
        Phase::Withdrawn => 7,
        Phase::Unknown => 8,
        Phase::Unobserved => 9,
    };
    attempt.window_phase(phase);
    if let Some(stopped) = &state.stopped {
        attempt.lease(stopped.base().scope.grant_generation);
        attempt.stopped(stopped.full_digest());
        attempt.flags(
            diagnostic::STOP_VALIDATED
                | diagnostic::STOP_ACK_MATCHED
                | diagnostic::STOP_ACK_CONSUMED,
        );
        if state.phase == Phase::Final {
            attempt.flags(diagnostic::FINAL_OBSERVED);
        }
        if state.final_receipt_published {
            attempt.flags(diagnostic::FINAL_PUBLISHED);
        }
    }
}

fn session_absent_with(state_cell: &Mutex<State>, io: &mut impl WindowIo) -> bool {
    match state_cell.lock().phase {
        Phase::Unobserved => true,
        Phase::Bound => io.sequence() == 0,
        _ => false,
    }
}

fn close_unobserved_with(
    state_cell: &Mutex<State>,
    io: &mut impl WindowIo,
) -> libos_common::Result<()> {
    let mut state = state_cell.lock();
    match state.phase {
        Phase::Unobserved => Ok(()),
        Phase::Bound if io.sequence() == 0 => {
            state.phase = Phase::Unobserved;
            Ok(())
        }
        _ => {
            state.phase = Phase::Unknown;
            Err(libos_common::Error::PermissionDenied)
        }
    }
}

fn stop_acked_with(
    state_cell: &Mutex<State>,
    lease_generation: u64,
    pages_digest: Digest256,
    expected_mode: w::ExpectedStoppedMode,
    grant: InputLifecycleGrantV1,
    io: &mut impl WindowIo,
    attempt: &Attempt<'_>,
) -> libos_common::Result<bool> {
    attempt.owner(grant);
    attempt.lease(lease_generation);
    attempt.stage(S::StopSequence);
    #[cfg(feature = "mac-graphics-interaction12")]
    observe_first_frame(state_cell, lease_generation, pages_digest, io);
    let root = {
        let state = state_cell.lock();
        note_window(&state, attempt);
        if matches!(state.phase, Phase::StopAcked | Phase::Final) {
            return Ok(true);
        }
        if state.phase != Phase::Bound {
            return Err(libos_common::Error::PermissionDenied);
        }
        // Initial publication does not imply that both MMIO projections
        // are already queryable. No retirement is polled while waiting.
        let observed_sequence = io.sequence();
        attempt.sequence(observed_sequence);
        if observed_sequence < STOP_SEQUENCE {
            return Ok(false);
        }
        attempt.flags(diagnostic::STOP_FRONTIER);
        attempt.stage(S::StopRoot);
        io.root_authority(state.target.as_ref())?
    };
    attempt.root(root.res_id);
    attempt.stage(S::StopIncarnation);
    let incarnation = io
        .projected_incarnation(root)
        .map_err(|_| libos_common::Error::PermissionDenied)?;
    let mut state = state_cell.lock();
    note_window(&state, attempt);
    if matches!(state.phase, Phase::StopAcked | Phase::Final) {
        return Ok(true);
    }
    if state.phase != Phase::Bound {
        return Err(libos_common::Error::PermissionDenied);
    }
    let result = (|| {
        attempt.stage(S::StopRecord);
        let record = io
            .read_record(STOP_SEQUENCE)
            .map_err(|_| libos_common::Error::PermissionDenied)?
            .ok_or(libos_common::Error::PermissionDenied)?;
        attempt.sequence(record.sequence);
        if record.kind == w::STOPPED && record.sequence == STOP_SEQUENCE {
            attempt.stopped(record.digest);
        }
        if record.kind != w::STOPPED {
            return Err(libos_common::Error::PermissionDenied);
        }
        attempt.stage(S::StopDecode);
        let decoded = StopRecord::decode(expected_mode, &record)
            .ok_or(libos_common::Error::PermissionDenied)?;
        let stopped = decoded.base();
        attempt.stage(S::StopChallenge);
        let challenge = io
            .read_challenge()
            .map_err(|_| libos_common::Error::PermissionDenied)?
            .ok_or(libos_common::Error::PermissionDenied)?;
        attempt.stage(S::StopBinding);
        if !stopped.scope.same_challenge(&challenge)
            || stopped.scope.grant_generation != lease_generation
            || stopped.scope.pages_digest != pages_digest
            || !grant.matches_target(
                stopped.scope.target_pid,
                stopped.scope.namespace,
                stopped.binding_digest,
            )
            || stopped.gpu.dma.address_incarnation != incarnation
            || stopped
                .dma
                .iter()
                .any(|dma| dma.address_incarnation != incarnation)
        {
            return Err(libos_common::Error::PermissionDenied);
        }
        attempt.flags(diagnostic::STOP_VALIDATED);
        attempt.stage(S::StopAck);
        let Some((_, digest)) = io
            .read_ack(STOP_SEQUENCE)
            .map_err(|_| libos_common::Error::PermissionDenied)?
        else {
            return Ok(false);
        };
        if digest != record.digest {
            return Err(libos_common::Error::PermissionDenied);
        }
        attempt.flags(diagnostic::STOP_ACK_MATCHED);
        attempt.stage(S::StopConsumed);
        if !io
            .read_ack_consumed(STOP_SEQUENCE)
            .map_err(|_| libos_common::Error::PermissionDenied)?
        {
            return Ok(false);
        }
        attempt.flags(diagnostic::STOP_ACK_CONSUMED);
        state.stopped = Some(decoded);
        state.phase = Phase::StopAcked;
        Ok(true)
    })();
    if result.is_err() {
        state.phase = Phase::Unknown;
    }
    note_window(&state, attempt);
    result
}

fn final_acked_with(
    state_cell: &Mutex<State>,
    grant: InputLifecycleGrantV1,
    io: &mut impl WindowIo,
    attempt: &Attempt<'_>,
) -> bool {
    attempt.owner(grant);
    attempt.stage(S::FinalRecord);
    let mut state = state_cell.lock();
    note_window(&state, attempt);
    if state.phase == Phase::Final {
        return state.final_receipt_published;
    }
    // No session: there is no final record to order and no receipt to publish.
    if state.phase == Phase::Unobserved {
        return true;
    }
    if state.phase != Phase::StopAcked {
        return false;
    }
    let result = (|| {
        let Some(record) = io.read_record(FINAL_SEQUENCE).map_err(|_| ())? else {
            return Ok(false);
        };
        attempt.sequence(record.sequence);
        attempt.flags(diagnostic::FINAL_OBSERVED);
        attempt.stage(S::FinalDecode);
        let decoded = state.stopped.as_ref().ok_or(())?;
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let stopped = decoded.base();
        let digest = decoded.full_digest();
        let parent = w::ParentClosed::decode(&record.payload[..record.length]).ok_or(())?;
        if record.kind != w::PARENT_CLOSED || parent.grant != grant || {
            #[cfg(not(feature = "mac-graphics-interaction12"))]
            {
                !parent.matches(stopped, digest)
            }
            #[cfg(feature = "mac-graphics-interaction12")]
            {
                !libos_common::mac_graphics_interaction_window::parent_matches(
                    &parent,
                    &decoded.payload,
                    digest,
                )
            }
        } {
            return Err(());
        }
        attempt.stage(S::FinalAck);
        let Some((_, ack)) = io.read_ack(FINAL_SEQUENCE).map_err(|_| ())? else {
            return Ok(false);
        };
        if ack != record.digest {
            return Err(());
        }
        attempt.stage(S::FinalConsumed);
        if !io.read_ack_consumed(FINAL_SEQUENCE)? {
            return Ok(false);
        }
        #[cfg(not(feature = "mac-graphics-interaction12"))]
        let receipt = libos_common::input_parent_final::Receipt {
            mode: decoded.mode(),
            lease_generation: stopped.scope.grant_generation,
            pages_digest: stopped.scope.pages_digest,
            parent_digest: record.digest,
            parent,
        };
        #[cfg(feature = "mac-graphics-interaction12")]
        let receipt = FinalReceipt {
            parent_digest: record.digest,
            parent,
            orchestrator: crate::spawn_server::startup_wait_observation::snapshot(),
        };
        if !receipt.valid() {
            return Err(());
        }
        // The immutable observation is emitted after the real decision. A
        // failed publication retains Final and cannot replay the I/O effect.
        state.phase = Phase::Final;
        attempt.stage(S::FinalPublish);
        let publication = io.publish_final(receipt);
        if publication.is_err() {
            attempt.unit_error();
        }
        state.final_receipt_published = publication.is_ok();
        if state.final_receipt_published {
            attempt.flags(diagnostic::FINAL_PUBLISHED);
        }
        note_window(&state, attempt);
        #[cfg(feature = "mac-graphics-interaction12")]
        if state.final_receipt_published {
            state.final_binding = Some((
                receipt.parent_digest,
                libos_common::control_retirement_probe::scope_digest(&receipt.encode()),
            ));
        }
        Ok(state.final_receipt_published)
    })();
    match result {
        Ok(value) => value,
        Err(()) => {
            attempt.unit_error();
            state.phase = Phase::Unknown;
            note_window(&state, attempt);
            false
        }
    }
}

#[cfg(all(test, not(feature = "mac-graphics-interaction12")))]
#[path = "input_target_tests.rs"]
mod tests;

#[cfg(all(test, feature = "mac-graphics-interaction12"))]
#[path = "input_target_interaction_tests.rs"]
mod interaction_tests;
